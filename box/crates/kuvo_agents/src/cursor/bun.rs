//! Cursor's own small pinned Bun runtime, fetched only on first Cursor setup or use.
//! Staged side by side under `<home>/run/agents/programs/bun/v_<version>/` via `program_updates::store`.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use futures_util::StreamExt;
use kuvo_os::platform::{Environment, Platform, env_value};
use sha2::{Digest, Sha256};

use crate::program_updates::store::{self, Staged};

pub const BUN_VERSION: &str = "1.4.5";

const PROGRAM: &str = "bun";
const MAX_ARCHIVE_BYTES: u64 = 160 * 1024 * 1024;
const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(180);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BunAsset {
    pub archive: &'static str,
    pub sha256: &'static str,
    pub binary: &'static str,
}

impl BunAsset {
    pub fn url(&self, version: &str) -> String {
        format!(
            "https://github.com/oven-sh/bun/releases/download/bun-v{version}/{}",
            self.archive
        )
    }
}

const ASSETS: &[(&str, &str, Option<bool>, &str, &str, &str)] = &[
    (
        "macos",
        "aarch64",
        None,
        "bun-darwin-aarch64.zip",
        "b5d6bc2e13caf14e57c89661e89efd073ff16165b41bfe43882616410609cd10",
        "bun",
    ),
    (
        "macos",
        "x86_64",
        None,
        "bun-darwin-x64-baseline.zip",
        "fb0121739a7e80e7511b6bfe4d2116422b48ba18a013acadef0c425348e95891",
        "bun",
    ),
    (
        "linux",
        "x86_64",
        Some(false),
        "bun-linux-x64-baseline.zip",
        "dcb23a18a1c2fff12d57bcef696dbbb42eb67fde29f43816ecb595459a24c463",
        "bun",
    ),
    (
        "linux",
        "x86_64",
        Some(true),
        "bun-linux-x64-musl-baseline.zip",
        "96fb94108eed872ff623ed39007d6b5699a83a5d0086fcfba84921c18145e3e6",
        "bun",
    ),
    (
        "linux",
        "aarch64",
        Some(false),
        "bun-linux-aarch64.zip",
        "18656a3bf0ea5641f5796ae4213b75255579a70a0fded2f337933785568cdf84",
        "bun",
    ),
    (
        "linux",
        "aarch64",
        Some(true),
        "bun-linux-aarch64-musl.zip",
        "d655765d3a0c0fdf707e27c7aa1a4f2c84f1bbc1f759db7e6e3d3c5be414396c",
        "bun",
    ),
    (
        "windows",
        "x86_64",
        None,
        "bun-windows-x64-baseline.zip",
        "3c081c73865e7a3453a9d514cc2ba3d699880621bcf67bb17241ff5194cb1d4b",
        "bun.exe",
    ),
    (
        "windows",
        "aarch64",
        None,
        "bun-windows-aarch64.zip",
        "41f57d49c3c6811888d9633c569e40b4eb1f7e92b5e5336e3abd3af03187d77a",
        "bun.exe",
    ),
];

pub fn asset_for(os: &str, arch: &str, musl: bool) -> Option<BunAsset> {
    ASSETS
        .iter()
        .find(|(o, a, m, ..)| *o == os && *a == arch && m.is_none_or(|w| w == musl))
        .map(|(_, _, _, archive, sha256, binary)| BunAsset {
            archive,
            sha256,
            binary,
        })
}

pub fn current_asset() -> io::Result<BunAsset> {
    let musl = cfg!(target_os = "linux") && linux_uses_musl();
    asset_for(std::env::consts::OS, std::env::consts::ARCH, musl).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "Grok Build's runtime isn't packaged for {}/{}.",
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        )
    })
}

fn linux_uses_musl() -> bool {
    let glibc = [
        "/lib64/ld-linux-x86-64.so.2",
        "/lib/x86_64-linux-gnu/libc.so.6",
        "/lib/ld-linux-aarch64.so.1",
        "/lib/aarch64-linux-gnu/libc.so.6",
    ];
    !glibc.iter().any(|p| Path::new(p).exists())
        && ["/lib/ld-musl-x86_64.so.1", "/lib/ld-musl-aarch64.so.1"]
            .iter()
            .any(|p| Path::new(p).exists())
}

pub enum Resolved {
    Override(PathBuf),
    Staged(Staged),
}

impl Resolved {
    pub fn executable(&self) -> &Path {
        match self {
            Self::Override(p) => p,
            Self::Staged(s) => &s.executable,
        }
    }
}

pub async fn ensure(home_root: &Path, env: &Environment) -> io::Result<Resolved> {
    if let Some(overridden) = env_opt(env, "KUVO_CURSOR_BUN") {
        let path = PathBuf::from(overridden);
        if !path.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("Grok Build's Bun wasn't found at {}.", path.display()),
            ));
        }
        return Ok(Resolved::Override(path));
    }
    let asset = current_asset()?;
    let version = env_opt(env, "KUVO_CURSOR_BUN_VERSION").unwrap_or_else(|| BUN_VERSION.to_owned());
    let url = env_opt(env, "KUVO_CURSOR_BUN_URL").unwrap_or_else(|| asset.url(&version));
    let sha = env_opt(env, "KUVO_CURSOR_BUN_SHA256").unwrap_or_else(|| asset.sha256.to_owned());
    ensure_from(home_root, &version, &url, &sha, asset.binary).await
}

pub(crate) async fn ensure_from(
    home_root: &Path,
    version: &str,
    url: &str,
    expected_sha: &str,
    binary_name: &str,
) -> io::Result<Resolved> {
    let (home, version, binary) = (
        home_root.to_owned(),
        version.to_owned(),
        binary_name.to_owned(),
    );
    if store::ready_version(&home, PROGRAM, &version, Path::new(&binary)).is_some() {
        let staged = tokio::task::spawn_blocking(move || {
            store::install_version(&home, PROGRAM, &version, Path::new(&binary), |_| Ok(()))
        })
        .await
        .map_err(io::Error::other)??;
        return Ok(Resolved::Staged(staged));
    }
    let parent = home.join("run/agents/programs").join(PROGRAM);
    kuvo_store::files::create_private_dirs(&parent)?;
    let archive = tempfile::Builder::new()
        .prefix(".bun-download-")
        .suffix(".zip")
        .tempfile_in(&parent)?;
    let archive_path = archive.path().to_owned();
    download_and_verify(url, &expected_sha.to_ascii_lowercase(), &archive_path).await?;
    let staged = tokio::task::spawn_blocking(move || {
        let _keep = archive;
        store::install_version(&home, PROGRAM, &version, Path::new(&binary), |dir| {
            extract_bun_binary(&archive_path, dir, &binary)
        })
    })
    .await
    .map_err(io::Error::other)??;
    Ok(Resolved::Staged(staged))
}

async fn download_and_verify(url: &str, expected_sha: &str, dest: &Path) -> io::Result<()> {
    let res = reqwest::Client::builder()
        .timeout(DOWNLOAD_TIMEOUT)
        .build()
        .map_err(io::Error::other)?
        .get(url)
        .send()
        .await
        .map_err(|e| io::Error::other(format!("Couldn't download Grok Build's runtime: {e}")))?;
    if !res.status().is_success() {
        return Err(io::Error::other(format!(
            "Couldn't download Grok Build's runtime (HTTP {}).",
            res.status().as_u16()
        )));
    }
    if res.content_length().is_some_and(|n| n > MAX_ARCHIVE_BYTES) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Grok Build's runtime download is larger than expected.",
        ));
    }
    let (mut file, mut hasher, mut total) = (File::create(dest)?, Sha256::new(), 0u64);
    let mut stream = res.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk
            .map_err(|e| io::Error::other(format!("Grok Build's runtime download failed: {e}")))?;
        total = total
            .checked_add(chunk.len() as u64)
            .filter(|n| *n <= MAX_ARCHIVE_BYTES)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Grok Build's runtime download is too large.",
                )
            })?;
        hasher.update(&chunk);
        file.write_all(&chunk)?;
    }
    file.flush()?;
    let actual = hex::encode(hasher.finalize());
    if actual != expected_sha {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Grok Build's runtime checksum mismatch (expected {expected_sha}, got {actual})."),
        ));
    }
    Ok(())
}

fn extract_bun_binary(archive: &Path, staging: &Path, binary_name: &str) -> io::Result<()> {
    let mut zip = zip::ZipArchive::new(File::open(archive)?)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    zip.validate_header_consistency()?;
    for i in 0..zip.len() {
        let entry = zip
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let name = entry.name()?.replace('\\', "/");
        if !entry.is_file()
            || name.contains("..")
            || name.starts_with('/')
            || !name
                .rsplit('/')
                .next()
                .unwrap_or("")
                .eq_ignore_ascii_case(binary_name)
        {
            continue;
        }
        let size = entry.size();
        if size == 0 || size > MAX_BINARY_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unexpected Bun binary size.",
            ));
        }
        let dest = staging.join(binary_name);
        let mut out = File::create(&dest)?;
        if io::copy(&mut entry.take(size + 1), &mut out)? != size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Truncated Bun binary.",
            ));
        }
        out.flush()?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;
        }
        return Ok(());
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("Grok Build's runtime archive didn't contain {binary_name}."),
    ))
}

fn env_opt(env: &Environment, name: &str) -> Option<String> {
    env_value(Platform::current(), env, name)
        .map(|v| v.to_string_lossy().trim().to_owned())
        .filter(|v| !v.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::{Response, body::Incoming, service::service_fn};
    use hyper_util::rt::TokioIo;
    use tokio::net::TcpListener;

    fn fake_zip(binary_name: &str, payload: &[u8]) -> (Vec<u8>, String) {
        let mut buf = io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buf);
            zip.start_file(
                format!("bun-test/{binary_name}"),
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(payload).unwrap();
            zip.finish().unwrap();
        }
        let bytes = buf.into_inner();
        let sha = hex::encode(Sha256::digest(&bytes));
        (bytes, sha)
    }

    #[test]
    fn a_symlink_cannot_be_installed_as_bun() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("bun.zip");
        let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
        zip.add_symlink(
            "bin/bun",
            "../../outside",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        drop(zip.finish().unwrap());
        assert!(extract_bun_binary(&archive, dir.path(), "bun").is_err());
        assert!(!dir.path().join("bun").exists());
    }

    #[test]
    fn a_conflicting_local_name_cannot_redirect_bun() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("stage");
        std::fs::create_dir(&staging).unwrap();
        let archive = dir.path().join("bun.zip");
        let (mut bytes, _) = fake_zip("bun.exe", b"binary");
        // Replace only the local name, keeping the central directory intact.
        let name = b"bun-test/bun.exe";
        let start = bytes.windows(name.len()).position(|w| w == name).unwrap();
        bytes[start..start + name.len()].copy_from_slice(b"../redirectedexe");
        std::fs::write(&archive, bytes).unwrap();
        assert!(extract_bun_binary(&archive, &staging, "bun.exe").is_err());
        assert!(!dir.path().join("redirectedexe").exists());
        assert!(!staging.join("bun.exe").exists());
    }

    async fn serve_bytes(bytes: Vec<u8>) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let body = bytes.clone();
                tokio::spawn(async move {
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(
                            TokioIo::new(stream),
                            service_fn(move |_: hyper::Request<Incoming>| {
                                let body = body.clone();
                                async move {
                                    Ok::<_, hyper::Error>(Response::new(http_body_util::Full::new(
                                        hyper::body::Bytes::from(body),
                                    )))
                                }
                            }),
                        )
                        .await;
                });
            }
        });
        (format!("http://{addr}/bun.zip"), handle)
    }

    #[test]
    fn pins_every_supported_platform() {
        for (os, arch, musl, name) in [
            ("macos", "aarch64", false, "bun-darwin-aarch64.zip"),
            ("macos", "x86_64", false, "bun-darwin-x64-baseline.zip"),
            ("linux", "x86_64", false, "bun-linux-x64-baseline.zip"),
            ("linux", "x86_64", true, "bun-linux-x64-musl-baseline.zip"),
            ("linux", "aarch64", false, "bun-linux-aarch64.zip"),
            ("linux", "aarch64", true, "bun-linux-aarch64-musl.zip"),
            ("windows", "x86_64", false, "bun-windows-x64-baseline.zip"),
            ("windows", "aarch64", false, "bun-windows-aarch64.zip"),
        ] {
            let asset = asset_for(os, arch, musl).unwrap();
            assert_eq!(asset.archive, name);
            assert_eq!(asset.sha256.len(), 64);
        }
    }

    #[tokio::test]
    async fn downloads_verifies_stages_and_updates_pin_with_leases() {
        let home = tempfile::tempdir().unwrap();
        let bin = if cfg!(windows) { "bun.exe" } else { "bun" };
        let (zip1, sha1) = fake_zip(bin, b"#!/bin/sh\necho bun-v1\n");
        let (url1, s1) = serve_bytes(zip1).await;

        assert!(
            ensure_from(home.path(), "1.0.0", &url1, &"0".repeat(64), bin)
                .await
                .is_err()
        );
        assert!(store::ready_version(home.path(), PROGRAM, "1.0.0", Path::new(bin)).is_none());

        let v1 = ensure_from(home.path(), "1.0.0", &url1, &sha1, bin)
            .await
            .unwrap();
        let v1_exe = v1.executable().to_owned();
        assert_eq!(std::fs::read(&v1_exe).unwrap(), b"#!/bin/sh\necho bun-v1\n");
        let lease = store::Lease::acquire_for_executable(&v1_exe).unwrap();
        drop(v1);

        let (zip2, sha2) = fake_zip(bin, b"#!/bin/sh\necho bun-v2\n");
        let (url2, s2) = serve_bytes(zip2).await;
        let v2 = ensure_from(home.path(), "2.0.0", &url2, &sha2, bin)
            .await
            .unwrap();
        assert!(v2.executable().is_file() && v1_exe.is_file());

        drop(lease);
        assert!(!v1_exe.exists() && v2.executable().is_file());
        s1.abort();
        s2.abort();
    }
}
