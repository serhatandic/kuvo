//! Native agent releases from npm, without an external installer or a Kuvo release catalogue.

use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use serde::Deserialize;
use sha2::{Digest, Sha512};
use std::{
    fs, io,
    io::{Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

const EXE: &str = if cfg!(windows) {
    "opencode.exe"
} else {
    "opencode"
};
const MAX_DOWNLOAD: usize = 400_000_000;
const MAX_EXPANDED: u64 = 500_000_000;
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

pub async fn download(root: &Path, package: &str, version: &str) -> io::Result<PathBuf> {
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
    let registry = std::env::var("KUVO_TEST_NPM_REGISTRY")
        .unwrap_or_else(|_| "https://registry.npmjs.org".into());
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(900))
        .build()
        .map_err(io::Error::other)?;
    let metadata: Metadata = client
        .get(format!(
            "{}/{}/{version}",
            registry.trim_end_matches('/'),
            package.replace('/', "%2F")
        ))
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?
        .json()
        .await
        .map_err(io::Error::other)?;
    let bad = || io::Error::other("The agent release doesn't match its registry metadata.");
    if metadata.version != version {
        return Err(bad());
    }
    let address = reqwest::Url::parse(&metadata.dist.tarball).map_err(io::Error::other)?;
    if address.scheme() != "https"
        && !(std::env::var_os("KUVO_TEST_NPM_REGISTRY").is_some()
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
        .tempdir_in(root)?;
    let archive = scratch.path().join("release.tgz");
    let mut output = fs::File::create(&archive)?;
    let mut stream = client
        .get(address)
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?
        .bytes_stream();
    let mut size = 0;
    let mut digest = Sha512::new();
    while let Some(bytes) = stream.next().await {
        let bytes = bytes.map_err(io::Error::other)?;
        size += bytes.len();
        if size > MAX_DOWNLOAD {
            return Err(bad());
        }
        digest.update(&bytes);
        output.write_all(&bytes)?;
    }
    drop(output);
    if digest.finalize().as_slice() != integrity {
        return Err(bad());
    }
    let staged = scratch.path().join("program");
    fs::create_dir(&staged)?;
    let path = staged.join(EXE);
    let unpack = path.clone();
    tokio::task::spawn_blocking(move || unpack_binary(&archive, &unpack))
        .await
        .map_err(io::Error::other)??;
    if super::installed_version(&path).await.as_deref() != Some(version) {
        return Err(io::Error::other(
            "The downloaded agent did not report the expected version.",
        ));
    }
    fs::write(staged.join(MANAGED), version)?;
    kuvo_store::files::sync_tree(&staged, root)?;
    fs::rename(staged, &target)?;
    kuvo_store::files::sync_parent(&target)?;
    Ok(executable)
}

fn unpack_binary(archive: &Path, executable: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(
        flate2::read::GzDecoder::new(fs::File::open(archive)?).take(MAX_EXPANDED),
    );
    let wanted = format!("package/bin/{EXE}");
    for entry in archive.entries()? {
        let mut entry = entry?;
        if entry.path_bytes() != wanted.as_bytes() {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            break;
        }
        let mut file = fs::File::create(executable)?;
        if io::copy(&mut entry, &mut file)? != entry.size() {
            break;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(0o700))?;
        }
        return Ok(());
    }
    Err(io::Error::other("The agent release has no executable."))
}

/// Keep the current native release and its predecessor. Leave older, unmarked
/// legacy engine folders alone: they belong to returning pre-Rust readers.
pub(super) fn retire(root: &Path) {
    if !fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut releases = entries
        .flatten()
        .filter_map(|entry| {
            if !entry.file_type().ok()?.is_dir() || !entry.path().join(MANAGED).is_file() {
                return None;
            }
            let version = entry.file_name().into_string().ok()?;
            let parts = version
                .split('.')
                .map(str::parse::<u64>)
                .collect::<Result<Vec<_>, _>>()
                .ok()?;
            (parts.len() == 3).then_some((parts, entry.path()))
        })
        .collect::<Vec<_>>();
    releases.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in releases.into_iter().skip(2) {
        let _ = fs::remove_dir_all(path);
    }
}
