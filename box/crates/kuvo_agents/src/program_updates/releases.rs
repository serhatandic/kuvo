//! Native agent releases from npm, without an external installer or a Kuvo release catalogue:
//! each checked against the registry's own checksum, as npm does, and run once before it's used.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::{
    fs, io,
    io::Read,
    path::{Component, Path, PathBuf},
    time::Duration,
};

const EXE: &str = if cfg!(windows) {
    "opencode.exe"
} else {
    "opencode"
};
const MAX_DOWNLOAD: u64 = 400_000_000;
const MAX_EXPANDED: u64 = 1_000_000_000;
const MANAGED: &str = ".kuvo-agent-release";

pub fn opencode_package() -> Option<String> {
    let system = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "windows",
        _ => return None,
    };
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(format!("@opencode/cli-{system}-{cpu}"))
}

/// One computer's build of an agent on npm, and its program in it.
#[derive(Clone, Debug)]
pub struct Build {
    pub package: String,
    /// What its version there has behind the agent's own: `-darwin-arm64`, where one package has
    /// every computer's.
    pub suffix: String,
    /// The file or folder of the archive that's it. A `.br` file is unpacked.
    pub part: String,
    /// The program, in the folder it's unpacked to.
    pub entry: PathBuf,
}

/// This computer as Node names it, which npm packages are named by: `darwin-arm64`.
pub fn node_platform() -> Option<String> {
    let system = match std::env::consts::OS {
        "macos" => "darwin",
        "linux" => "linux",
        "windows" => "win32",
        _ => return None,
    };
    let cpu = match std::env::consts::ARCH {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return None,
    };
    Some(format!("{system}-{cpu}"))
}

#[derive(Deserialize)]
struct Metadata {
    version: String,
    dist: Distribution,
}
#[derive(Deserialize)]
struct Distribution {
    tarball: String,
    integrity: String,
}

/// (Tests name a registry of their own.)
fn test_registry() -> Option<String> {
    std::env::var("KUVO_TEST_NPM_REGISTRY").ok().filter(|registry| !registry.is_empty())
}

/// `parts`: where what was loaded stays when it breaks off, for the next try.
pub async fn download(root: &Path, parts: &Path, package: &str, version: &str) -> io::Result<PathBuf> {
    download_from(root, parts, package, version, test_registry().as_deref()).await
}

pub(super) async fn download_from(
    root: &Path, parts: &Path, package: &str, version: &str, test_registry: Option<&str>,
) -> io::Result<PathBuf> {
    let components = version.split('.').collect::<Vec<_>>();
    if components.len() != 3 || components.iter().any(|part| part.parse::<u64>().is_err()) {
        return Err(io::Error::other("Invalid release version."));
    }
    kuvo_store::files::create_private_dirs(root)?;
    if !fs::symlink_metadata(root)?.is_dir() {
        return Err(io::Error::other(
            "The agent releases folder is not a directory.",
        ));
    }
    let target = root.join(version);
    let executable = target.join(EXE);
    if target.exists() {
        if fs::symlink_metadata(&target)?.is_dir()
            && fs::symlink_metadata(&executable).is_ok_and(|info| info.is_file())
            && super::installed_version(&executable).await.as_deref() == Some(version)
        {
            return Ok(executable);
        }
        return Err(io::Error::other(
            "An incomplete agent release already exists.",
        ));
    }
    let build = Build {
        package: package.to_owned(),
        suffix: String::new(),
        part: format!("package/bin/{EXE}"),
        entry: EXE.into(),
    };
    let unpacked = unpacked_from(&build, version, root, parts, test_registry).await?;
    let staged = unpacked.path().join(PROGRAM);
    fs::write(staged.join(MANAGED), version)?;
    kuvo_store::files::sync_tree(&staged, root)?;
    fs::rename(staged, &target)?;
    kuvo_store::files::sync_parent(&target)?;
    Ok(executable)
}

/// The folder in an `unpacked` release that has the program.
pub(super) const PROGRAM: &str = "program";

/// `version` of `build`, downloaded and unpacked to `PROGRAM` in a folder of its own in `inside`,
/// gone when dropped. Its checksum is the registry's, and it said its version when it was run.
pub(super) async fn unpacked(build: &Build, version: &str, inside: &Path) -> io::Result<tempfile::TempDir> {
    unpacked_from(build, version, inside, inside, test_registry().as_deref()).await
}

async fn unpacked_from(
    build: &Build, version: &str, inside: &Path, parts: &Path, test_registry: Option<&str>,
) -> io::Result<tempfile::TempDir> {
    let registry = test_registry.unwrap_or("https://registry.npmjs.org");
    let named = format!("{version}{}", build.suffix);
    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(30))
        .build()
        .map_err(io::Error::other)?;
    let metadata: Metadata = client
        .get(format!(
            "{}/{}/{named}",
            registry.trim_end_matches('/'),
            build.package.replace('/', "%2F")
        ))
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?
        .json()
        .await
        .map_err(io::Error::other)?;
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "The agent release doesn't match its registry metadata.");
    if metadata.version != named {
        return Err(bad());
    }
    let address = reqwest::Url::parse(&metadata.dist.tarball).map_err(io::Error::other)?;
    if address.scheme() != "https"
        && !(test_registry.is_some()
            && address.scheme() == "http"
            && matches!(address.host_str(), Some("127.0.0.1" | "localhost")))
    {
        return Err(bad());
    }
    let integrity = metadata
        .dist
        .integrity
        .strip_prefix("sha512-")
        .and_then(|value| STANDARD.decode(value).ok())
        .filter(|value| value.len() == 64)
        .ok_or_else(bad)?;
    let scratch = tempfile::Builder::new()
        .prefix(".agent-download-")
        .tempdir_in(inside)?;
    let archive = scratch.path().join("release.tgz");
    kuvo_store::files::create_private_dirs(parts)?;
    let kept = format!(".agent-part-{}-", build.package.replace(['/', '@'], "_"));
    let part = parts.join(format!("{kept}{named}"));
    let turn = crate::download::turn(&part).await;
    // (Of an older version, never asked for again.)
    for older in fs::read_dir(parts)?.flatten().filter(|file| file.path() != part && file.file_name().to_string_lossy().starts_with(&kept)) {
        let _ = fs::remove_file(older.path());
    }
    crate::download::load(address.as_str(), &part, MAX_DOWNLOAD).await?;
    // (It's this one's from here: right, it's unpacked; wrong, the next try starts from nothing.)
    fs::rename(&part, &archive)?;
    drop(turn);
    let read = archive.clone();
    let digest = tokio::task::spawn_blocking(move || {
        let mut digest = Sha512::new();
        io::copy(&mut fs::File::open(read)?, &mut digest)?;
        io::Result::Ok(digest.finalize())
    })
    .await
    .map_err(io::Error::other)??;
    if digest.as_slice() != integrity {
        return Err(bad());
    }
    let staged = scratch.path().join(PROGRAM);
    fs::create_dir(&staged)?;
    let executable = staged.join(&build.entry);
    let wanted = build.clone();
    tokio::task::spawn_blocking(move || {
        unpack(&archive, &wanted, &staged)?;
        fs::remove_file(&archive)
    })
    .await
    .map_err(io::Error::other)??;
    if super::installed_version(&executable).await.as_deref() != Some(version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "The downloaded agent did not report the expected version.",
        ));
    }
    Ok(scratch)
}

/// The files of `build.part` in `archive`, in `folder`. Links and anything outside it are left.
pub(super) fn unpack(archive: &Path, build: &Build, folder: &Path) -> io::Result<()> {
    let bad = || io::Error::new(io::ErrorKind::InvalidData, "The agent release isn't packed as expected.");
    let mut archive = tar::Archive::new(
        flate2::read::GzDecoder::new(fs::File::open(archive)?).take(MAX_EXPANDED),
    );
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path = entry.path()?.into_owned();
        let Ok(rest) = path.strip_prefix(&build.part) else { continue };
        let whole = rest.as_os_str().is_empty();
        let relative = if whole { build.entry.as_path() } else { rest };
        if !relative.components().all(|part| matches!(part, Component::Normal(_))) {
            return Err(bad());
        }
        let target = folder.join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        #[cfg(unix)]
        let runs = relative == build.entry || entry.header().mode()? & 0o111 != 0;
        let mut file = fs::File::create_new(&target)?;
        if whole && build.part.ends_with(".br") {
            let mut plain = brotli_decompressor::Decompressor::new(&mut entry, 64 * 1024).take(MAX_EXPANDED);
            io::copy(&mut plain, &mut file)?;
        } else {
            let size = entry.size();
            if io::copy(&mut entry, &mut file)? != size {
                return Err(bad());
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(if runs { 0o700 } else { 0o600 }))?;
        }
    }
    if folder.join(&build.entry).is_file() {
        Ok(())
    } else {
        Err(io::Error::other("The agent release has no executable."))
    }
}
