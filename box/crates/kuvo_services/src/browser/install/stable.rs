//! Chrome for Testing's Stable release is prepared beside the running build.
//! Only the browser manager can publish it, after a successful idle launch.
use super::*;
use base64::{Engine, engine::general_purpose::STANDARD};
use tokio::io::AsyncWriteExt;

const LIST: &str = "https://googlechromelabs.github.io/chrome-for-testing/last-known-good-versions-with-downloads.json";
const DAY: Duration = Duration::from_secs(86_400);
const MAX_ARCHIVE: u64 = 512 * 1024 * 1024;

fn version(value: &str) -> Option<[u32; 4]> {
    let parts: Vec<_> = value
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<_, _>>()
        .ok()?;
    let parts: [u32; 4] = parts.try_into().ok()?;
    (parts
        .iter()
        .map(u32::to_string)
        .collect::<Vec<_>>()
        .join(".")
        == value)
        .then_some(parts)
}

fn newer(a: &str, b: &str) -> bool {
    version(a).zip(version(b)).is_some_and(|(a, b)| a > b)
}
fn platform(pin: &Pin) -> &'static str {
    match (pin.system, pin.arch.as_str()) {
        (BrowserSystem::Mac, "aarch64") => "mac-arm64",
        (BrowserSystem::Mac, _) => "mac-x64",
        (BrowserSystem::Linux, "aarch64") => "linux-arm64",
        (BrowserSystem::Linux, _) => "linux64",
        (BrowserSystem::Windows, _) => "win64",
    }
}
fn address(setup: &Setup, url: &str) -> String {
    setup.source.as_ref().map_or_else(
        || url.to_owned(),
        |source| {
            format!(
                "{}/{}",
                source.trim_end_matches('/'),
                url.trim_start_matches("https://")
            )
        },
    )
}
pub(super) fn last_checked(folder: &Path) -> Option<i64> {
    files::text_of(&folder.join("stable-checked"))?
        .trim()
        .parse()
        .ok()
}
pub(super) async fn follow(
    setup: Arc<Setup>,
    mut status: watch::Receiver<Status>,
    stop: CancellationToken,
) {
    if !setup.downloads {
        return;
    }
    loop {
        let had_browser = in_use(&setup.folder).is_some();
        let result = check(&setup, &stop).await;
        if stop.is_cancelled() {
            return;
        }

        if let Err(error) = &result {
            eprintln!("Chrome Stable check: {error}");
        }
        let _ = files::write_secret(
            &setup.folder.join("stable-checked"),
            now().to_string().as_bytes(),
        );
        if let Ok(pin) = &setup.pin
            && let Some((current, _)) = in_use(&setup.folder)
            && candidate(&setup.folder, &current, pin).is_some()
        {
            setup.staged.notify_one();
        }
        let installed = in_use(&setup.folder).is_some();
        if installed && !had_browser {
            continue;
        }
        let wait = Instant::now()
            + if result.is_err() {
                if result
                    .as_ref()
                    .is_err_and(|error| error.kind() == io::ErrorKind::WouldBlock)
                {
                    Duration::from_secs(5)
                } else {
                    Duration::from_secs(3600)
                }
            } else {
                DAY
            };
        loop {
            tokio::select! {
                () = stop.cancelled() => return,
                () = sleep_until(wait) => break,
                result = status.changed(), if !installed => {
                    if result.is_err() { return; }
                    if in_use(&setup.folder).is_some() { break; }
                }
            }
        }
    }
}

async fn check(setup: &Setup, stop: &CancellationToken) -> io::Result<()> {
    let pin = setup
        .pin
        .as_ref()
        .map_err(|why| io::Error::other(why.clone()))?;
    files::create_private_dirs(&setup.folder)?;
    let list_request = setup
        .client
        .get(address(setup, LIST))
        .timeout(Duration::from_secs(30))
        .send();
    let mut response = tokio::select! {
        () = stop.cancelled() => return Ok(()),
        result = list_request => result.map_err(io::Error::other)?.error_for_status().map_err(io::Error::other)?,
    };
    if response.status() != reqwest::StatusCode::OK {
        return Err(io::Error::other("Unexpected Chrome Stable list response."));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = tokio::select! { () = stop.cancelled() => return Ok(()), result = response.chunk() => result.map_err(io::Error::other)? }
    {
        if bytes.len() + chunk.len() > 1024 * 1024 {
            return Err(io::Error::other("Chrome release list is too large."));
        }
        bytes.extend_from_slice(&chunk);
    }
    let list: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let stable = &list["channels"]["Stable"];
    let release = stable["version"]
        .as_str()
        .filter(|v| version(v).is_some())
        .ok_or_else(|| io::Error::other("Invalid Stable version."))?;
    let Some((current, installed)) = in_use(&setup.folder) else {
        return Ok(());
    };
    if at_least(&installed, release) || !newer(release, &pin.version) {
        return Ok(());
    }
    let platform = platform(pin);
    let expected_url = format!(
        "https://storage.googleapis.com/chrome-for-testing-public/{release}/{platform}/chrome-{platform}.zip"
    );
    let entry = stable["downloads"]["chrome"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["platform"] == platform));
    if entry.and_then(|item| item["url"].as_str()) != Some(expected_url.as_str()) {
        return Err(io::Error::other(
            "Stable download URL does not match the release and platform.",
        ));
    }
    let id = format!(
        "{release}-stable-{}",
        pin.id.rsplit('-').next().unwrap_or_default()
    );
    if candidate(&setup.folder, &current, pin)
        .is_some_and(|(path, _)| path == setup.folder.join(&id))
    {
        return Ok(());
    }

    let _turn = tokio::select! { () = stop.cancelled() => return Ok(()), turn = setup.install_turn.lock() => turn };
    if in_use(&setup.folder).is_some_and(|(_, installed)| at_least(&installed, release)) {
        return Ok(());
    }
    let _lock = OwnedLock::acquire(
        &setup.home.join("run/.browser-installing"),
        Duration::from_secs(1),
    )?;
    let stage = tempfile::Builder::new()
        .prefix(".stable-download-")
        .tempdir_in(&setup.folder)?;
    let chrome = stage.path().join("chrome.zip");
    tokio::select! { () = stop.cancelled() => return Ok(()), result = fetch(setup, &expected_url, &chrome, pin) => result? };

    let mut packages = Vec::new();
    for (i, package) in pin.packages.iter().enumerate() {
        let file = stage.path().join(format!("{i}.rpm"));
        let mut found = false;
        for base in [
            "https://dl.rockylinux.org/pub/rocky/8",
            "https://dl.rockylinux.org/vault/rocky/8.10",
        ] {
            let url = format!("{base}/{}/{}/os/{}", package.repo, pin.arch, package.path);
            let transfer = download(
                &setup.client,
                &url,
                setup.source.as_deref(),
                &package.expected,
                &file,
                || true,
                |_| {},
            );
            if tokio::select! { () = stop.cancelled() => return Ok(()), result = transfer => result? }
            {
                found = true;
                break;
            }
        }
        if !found {
            return Err(io::Error::other("Chrome dependency unavailable."));
        }
        packages.push((i, file));
    }
    let folder = setup.folder.clone();
    let release = release.to_owned();
    tokio::task::spawn_blocking(move || {
        let _stage = stage;
        put_build(
            &folder,
            &id,
            &release,
            pin_system(platform),
            &chrome,
            packages,
            false,
            Some(platform),
        )
    })
    .await
    .map_err(io::Error::other)?
}

fn pin_system(platform: &str) -> BrowserSystem {
    if platform.starts_with("mac-") {
        BrowserSystem::Mac
    } else if platform.starts_with("win") {
        BrowserSystem::Windows
    } else {
        BrowserSystem::Linux
    }
}

// CfT has no release digest manifest. Require both Cloud Storage object
// checksums (CRC32C and MD5) alongside HTTPS, length and archive checks.
async fn fetch(setup: &Setup, url: &str, target: &Path, pin: &Pin) -> io::Result<()> {
    let mut response = setup
        .client
        .get(address(setup, url))
        .timeout(Duration::from_secs(1800))
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(io::Error::other("Incomplete Chrome archive."));
    }
    let size = response
        .content_length()
        .filter(|n| *n > 0 && *n <= MAX_ARCHIVE)
        .ok_or_else(|| io::Error::other("Invalid Chrome archive size."))?;
    let needed = (size + pin.packages.iter().map(|p| p.expected.size).sum::<u64>())
        .saturating_mul(4)
        .saturating_add(200_000_000);
    if kuvo_os::platform::available_space(&setup.folder).is_ok_and(|free| free < needed) {
        return Err(io::Error::other("Not enough free space for Chrome update."));
    }
    let hashes: Vec<_> = response
        .headers()
        .get_all("x-goog-hash")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect();
    let digest = |name: &str, size: usize| -> io::Result<Vec<u8>> {
        let mut values = hashes.iter().filter_map(|v| v.strip_prefix(name));
        let Some(value) = values.next() else {
            return Err(io::Error::other(format!(
                "Missing Chrome object checksum: {name}"
            )));
        };
        if values.next().is_some() {
            return Err(io::Error::other("Duplicate Google object checksum."));
        }
        STANDARD
            .decode(value)
            .ok()
            .filter(|v| v.len() == size)
            .ok_or_else(|| io::Error::other("Invalid Google object checksum."))
    };
    let hash = digest("crc32c=", 4)?;
    let expected_md5 = digest("md5=", 16)?;
    let mut md5 = md5::Md5::new();
    let mut table = [0u32; 256];
    for (i, value) in table.iter_mut().enumerate() {
        let mut crc = i as u32;
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0x82f63b78 & 0u32.wrapping_sub(crc & 1));
        }
        *value = crc;
    }
    let mut crc = !0u32;
    let mut count = 0;
    let started = Instant::now();
    let mut file = tokio::fs::File::create(target).await?;
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        count += chunk.len() as u64;
        if count > size {
            return Err(io::Error::other("Chrome archive exceeds its stated size."));
        }
        for byte in &chunk {
            crc = table[((crc ^ u32::from(*byte)) & 255) as usize] ^ (crc >> 8);
        }
        md5.update(&chunk);
        file.write_all(&chunk).await?;
        download::pace(started, count).await;
    }
    if count != size
        || (!crc).to_be_bytes().as_slice() != hash.as_slice()
        || md5.finalize().as_slice() != expected_md5.as_slice()
    {
        return Err(io::Error::other("Chrome archive checksum mismatch."));
    }
    file.sync_all().await
}

pub(super) fn candidate(folder: &Path, current: &Path, pin: &Pin) -> Option<(PathBuf, String)> {
    let id = files::text_of(&folder.join("stable-candidate"))?;
    let (release, suffix) = id.split_once("-stable-")?;
    version(release)?;
    if !newer(release, &pin.version) || Some(suffix) != pin.id.rsplit('-').next() {
        return None;
    }
    let previous = files::text_of(&current.join("chromium-version")).unwrap_or_else(|| "0".into());
    if at_least(previous.trim(), release) {
        return None;
    }
    let build = folder.join(&id);
    if !fs::symlink_metadata(&build).is_ok_and(|m| m.is_dir()) || !has_browser(&build) {
        return None;
    }
    Some((build, release.to_owned()))
}
pub(super) fn accept(folder: &Path, build: &Path, previous: &Path) -> io::Result<()> {
    let id = build
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid build name."))?;
    let current = folder.join("current");
    // COMPAT(2027-03-11): Replace the installed browser directory with the new versioned selection without losing it. Goes when supported upgrades, restores and rollbacks no longer need the old records.
    let legacy = fs::symlink_metadata(&current).is_ok_and(|m| m.is_dir());
    let saved = legacy.then(|| folder.join(format!("legacy-{}", now())));
    let previous = saved.as_deref().unwrap_or(previous);
    let previous_id = previous
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::other("Invalid previous browser build."))?;
    // Write the retention record before publication. If this can't be saved,
    // keep the old browser and profile instead of risking destructive pruning.
    files::write_secret(&folder.join("stable-previous"), previous_id.as_bytes())?;
    if let Some(saved) = saved {
        exchange_legacy(folder, id, &saved, &current)?;
    } else {
        if let Err(error) = publish(folder, id) {
            if !in_use(folder)
                .is_some_and(|(build, _)| build.file_name().and_then(|n| n.to_str()) == Some(id))
            {
                return Err(error);
            }
            eprintln!("Couldn't flush Chrome's new selection: {error}");
        }
        if let Err(error) = files::sync_parent(&current) {
            eprintln!("Couldn't flush Chrome's new selection: {error}");
        }
    }
    let _ = files::remove_file_synced(&folder.join("stable-candidate"));
    prune(folder, build);
    Ok(())
}
// Old releases sometimes used a real directory for current. Exchange its
// entry with the new symlink in one operation so a crash cannot remove the
// current browser or discard the only known-good legacy build.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn exchange_legacy(folder: &Path, id: &str, saved: &Path, current: &Path) -> io::Result<()> {
    archive::link(Path::new(id), saved)?;
    match files::exchange_entries(saved, current) {
        Ok(()) => Ok(()),
        Err(error)
            if in_use(folder).is_some_and(|(build, _)| {
                build.file_name().and_then(|n| n.to_str()) == Some(id)
            }) =>
        {
            eprintln!("Couldn't flush Chrome's new selection: {error}");
            Ok(())
        }
        Err(error) => {
            let _ = files::remove_file_synced(saved);
            Err(error)
        }
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn exchange_legacy(_folder: &Path, _id: &str, _saved: &Path, _current: &Path) -> io::Result<()> {
    Err(io::Error::other(
        "Cannot safely exchange a legacy browser directory.",
    ))
}

// A staged release may replace an earlier staged release even while Chrome is
// busy. Keep the selected build, the previous successful build and the candidate.
pub(super) fn prune(folder: &Path, keep: &Path) {
    let current = in_use(folder).map(|(build, _)| build);
    let previous = files::text_of(&folder.join("stable-previous"));
    let staging = current
        .as_ref()
        .is_none_or(|current| keep.canonicalize().ok().as_ref() != Some(current));
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == keep
            || current
                .as_ref()
                .is_some_and(|current| path.canonicalize().ok().as_ref() == Some(current))
            || previous
                .as_deref()
                .is_some_and(|id| entry.file_name() == id)
        {
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if staging && !name.contains("-stable-") {
            continue;
        }
        if !name.starts_with("legacy-")
            && !name
                .split_once('-')
                .is_some_and(|(release, _)| version(release).is_some())
        {
            continue;
        }
        if entry.file_type().is_ok_and(|ty| ty.is_dir())
            && files::text_of(&path.join("chromium-version")).is_some()
            && has_browser(&path)
            && !running(&path)
        {
            let _ = files::remove_tree_synced(&path);
        }
    }
}
pub(super) fn reject(folder: &Path, build: &Path) {
    let _ = files::remove_file_synced(&folder.join("stable-candidate"));
    if !running(build) {
        let _ = files::remove_tree_synced(build);
    }
}
