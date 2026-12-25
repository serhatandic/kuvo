//! Preparation and activation of a signed fleet release.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};

use kuvo_store::{files, home::Home};
use serde::Deserialize;

use crate::{
    Release, SELECTOR,
    manifest::{AppPack, ReleaseRef, SignedRelease, local_target},
    prepare_command::version_order,
    read_record, read_state, retirement, staging, update_status,
};

mod offer;

const MAX_BRIDGE_ENVELOPE: usize = 8192;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timing {
    peer_transfer_ms: u64,
    keeper_trial_ms: u64,
}

static TIMING: LazyLock<Timing> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../resources/shared/fleet-timing.json"))
        .expect("valid fleet timing")
});

pub fn peer_transfer_limit() -> Duration {
    Duration::from_millis(TIMING.peer_transfer_ms)
}

pub(crate) fn keeper_trial_limit() -> Duration {
    Duration::from_millis(TIMING.keeper_trial_ms)
}

#[derive(Clone)]
pub struct Candidate {
    signed: SignedRelease,
    envelope: String,
}

pub struct InstallerMedia {
    pub pack_name: String,
    pub pack_sha256: String,
    pub archive: Vec<u8>,
}

impl Candidate {
    pub fn verify(envelope: String, key: &[String]) -> io::Result<Self> {
        let candidate = Self::verify_signed(envelope, key)?;
        if !candidate.signed.spreads() {
            return Err(io::Error::other(
                "This release cannot be shared with your setup.",
            ));
        }
        Ok(candidate)
    }

    fn verify_signed(envelope: String, key: &[String]) -> io::Result<Self> {
        if envelope.len() as u64 > staging::MAX_ENVELOPE {
            return Err(io::Error::other("That release can't be read."));
        }
        let signed = SignedRelease::verify(envelope.as_bytes(), key)?;
        Ok(Self { signed, envelope })
    }

    pub fn envelope(&self) -> &str {
        &self.envelope
    }
    pub fn version(&self) -> &str {
        self.signed.version()
    }

    pub fn engine(&self) -> &str {
        self.signed.engine()
    }

    /// The version a computer runs, confirmed, before it takes this release (box/2); none for box/1.
    pub fn requires(&self) -> Option<&str> {
        self.signed.requires()
    }

    pub(crate) fn launches_rust(&self) -> bool {
        self.signed.launches_rust()
    }

    /// Private releases publish packs next to their channel manifest. Public
    /// GitHub release packs are versioned, so use the installed public channel.
    /// The manifest's name there is as for a public channel, by whether this computer is `past` 0.8.0.
    pub(crate) fn private_feed(&self, past: bool) -> Option<String> {
        let pack = self.signed.pack_for(local_target().ok()?).ok()?;
        let url = reqwest::Url::parse(&pack.url).ok()?;
        if url.host_str() == Some("github.com") || !matches!(url.scheme(), "http" | "https") {
            return None;
        }
        Some(url.join(crate::stone::feed_name(past)).ok()?.to_string())
    }

    /// When computers switch to it (0: at once).
    pub fn switch_at(&self) -> i64 {
        self.signed.switch_at()
    }

    pub fn newer_than(&self, version: Option<&str>) -> bool {
        version_order(self.version()) > version.and_then(version_order)
    }

    /// Whether this computer takes this release now (`crate::stone::admit`).
    pub fn admitted(&self, home: &Home, keys: &[String]) -> io::Result<()> {
        crate::stone::admit(home, &self.signed, keys)
    }

    /// What this computer runs before it can take this release, where it can't yet.
    pub(crate) fn behind(&self, home: &Home, keys: &[String]) -> Option<crate::stone::Behind> {
        crate::stone::required_first(home, &self.signed, keys)
    }

    /// Whether a computer runs this release, judged by the build it runs and not its version's
    /// name: on a later version it does; on this one only from this release's pack for it (the
    /// compatibility step a TypeScript box takes first carries the same version).
    pub fn runs_on(
        &self,
        version: Option<&str>,
        target: Option<&str>,
        installed: Option<&str>,
    ) -> bool {
        let (Some(running), Some(chosen)) = (
            version.and_then(version_order),
            version_order(self.version()),
        ) else {
            return false;
        };
        running > chosen
            || running == chosen
                && installed.is_some_and(|installed| {
                    self.signed
                        .pack_running(target)
                        .is_some_and(|pack| pack.sha256 == installed)
                })
    }

    pub fn matches_pack(&self, target: &str, digest: &str) -> bool {
        self.pack_digest(target) == Some(digest)
    }

    pub fn pack_digest(&self, target: &str) -> Option<&str> {
        Some(self.signed.pack_for(target).ok()?.sha256.as_str())
    }

    /// The desktop app's pack for this computer, where the release has one.
    pub fn app(&self) -> Option<AppPack> {
        self.signed.app_for(local_target().ok()?)
    }

    /// The name this computer's own pack of this release is published under.
    pub fn pack_name(&self) -> io::Result<String> {
        self.signed.pack_for(local_target()?)?.filename()
    }

    /// This computer's own pack of this release, checked against its signed manifest: the one that's
    /// kept here, or, where that's damaged or gone, downloaded again and kept in its place.
    pub(crate) async fn whole_pack(
        &self,
        home: &Home,
        keys: &[String],
        fetcher: &Fetcher,
    ) -> io::Result<File> {
        let mut file = self.archive(home, keys, fetcher).await?;
        let folder = self.local()?.target()?.folder(home.root());
        let sha256 = self.local()?.sha256;
        tokio::task::spawn_blocking(move || {
            let kept = folder.join("pack");
            let whole = File::open(&kept)
                .is_ok_and(|mut kept| staging::verify_pack(&mut kept, &sha256).is_ok());
            if !whole && folder.is_dir() {
                file.seek(SeekFrom::Start(0))?;
                let mut again = tempfile::NamedTempFile::new_in(&folder)?;
                io::copy(&mut file, &mut again)?;
                again.as_file().sync_all()?;
                files::replace_synced(&again.into_temp_path(), &kept)?;
            }
            file.seek(SeekFrom::Start(0))?;
            Ok(file)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub fn local(&self) -> io::Result<ReleaseRef> {
        Ok(self
            .signed
            .reference(self.signed.pack_for(local_target()?)?))
    }

    pub fn bridge(&self, key: &[String]) -> io::Result<Option<Self>> {
        let Some(envelope) = self.signed.bridge() else {
            return Ok(None);
        };
        if envelope.len() > MAX_BRIDGE_ENVELOPE {
            return Err(io::Error::other(
                "The TypeScript bridge manifest is too large.",
            ));
        }
        let bridge = Self::verify(envelope.into(), key)?;
        if !self.signed.launches_rust()
            || bridge.signed.launches_rust()
            || bridge.signed.bridge().is_some()
            || !self.newer_than(Some(bridge.version()))
        {
            return Err(io::Error::other(
                "That release has an invalid TypeScript bridge.",
            ));
        }
        Ok(Some(bridge))
    }

    /// The TypeScript bridge an update on `target` keeps: only where it runs, as the bridge's
    /// manifest says (native Windows never ran TypeScript), so elsewhere it's never fetched.
    pub fn bridge_for(&self, key: &[String], target: &str) -> io::Result<Option<Self>> {
        Ok(self
            .bridge(key)?
            .filter(|bridge| bridge.signed.runs_on(target)))
    }

    pub fn kept(home: &Home, key: &[String]) -> Option<Self> {
        let envelope = files::text_of(&home.updates().join("release/boxes.json"))?;
        Self::verify(envelope, key).ok()
    }

    pub fn is_prepared(&self, home: &Home) -> io::Result<bool> {
        let release = self.local()?;
        let target = release.target()?;
        if read_state::<ReleaseRef>(&home.run().join("fleet-ready.json"))?.as_ref()
            != Some(&release)
        {
            return Ok(false);
        }
        if update_status::trial_failure(home, &release.version, &release.sha256).is_some() {
            return Ok(false);
        }
        match target.validate(home.root()) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }

    pub async fn download_or_held(
        &self,
        home: &Home,
        key: &[String],
        fetcher: &Fetcher,
    ) -> io::Result<Vec<u8>> {
        let (home, key, reference) = (home.clone(), key.to_owned(), self.local()?);
        let held = tokio::task::spawn_blocking(move || {
            HeldPack::find(&home, &key, &reference.version, Some(&reference.sha256))
                .ok()??
                .into_verified_bytes()
                .ok()
        })
        .await
        .map_err(io::Error::other)?;
        match held {
            Some(bytes) => Ok(bytes),
            None => self.download(fetcher).await,
        }
    }

    /// Reuse a verified local or peer archive, otherwise stream the signed
    /// pack directly to a scratch file in this installation.
    pub(crate) async fn archive(
        &self,
        home: &Home,
        keys: &[String],
        fetcher: &Fetcher,
    ) -> io::Result<File> {
        let local = self.local()?;
        let (held_home, keys, reference) = (home.clone(), keys.to_vec(), local.clone());
        let held = tokio::task::spawn_blocking(move || {
            let mut held = HeldPack::find(
                &held_home,
                &keys,
                &reference.version,
                Some(&reference.sha256),
            )
            .ok()??;
            staging::verify_pack(&mut held.file, &reference.sha256).ok()?;
            Some(held.file)
        })
        .await
        .map_err(io::Error::other)?;
        let mut file = match held {
            Some(file) => file,
            None => {
                let pack = self.signed.pack_for(local_target()?)?;
                files::create_private_dirs(&home.updates())?;
                let mut file = tempfile::tempfile_in(home.updates())?;
                for wait in [
                    Duration::from_secs(5),
                    Duration::from_secs(20),
                    Duration::ZERO,
                ] {
                    file.set_len(0)?;
                    file.seek(SeekFrom::Start(0))?;
                    match download_once_into(
                        &fetcher.0,
                        &pack.url,
                        staging::MAX_PACK,
                        Duration::from_secs(300),
                        &mut file,
                    )
                    .await
                    {
                        Ok(()) => break,
                        Err(DownloadError::Request(error))
                            if !wait.is_zero() && retry_download(&error) =>
                        {
                            tokio::time::sleep(wait).await;
                        }
                        Err(error) => return Err(error.into_io()),
                    }
                }
                file
            }
        };
        tokio::task::spawn_blocking(move || {
            staging::verify_pack(&mut file, &local.sha256)?;
            Ok(file)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) async fn prepare_file(
        self,
        home: Home,
        file: File,
        step: impl Fn(update_status::Step) + Send + 'static,
    ) -> io::Result<()> {
        tokio::task::spawn_blocking(move || {
            staging::prepare_file(
                &home,
                &self.signed,
                local_target()?,
                file,
                self.envelope.as_bytes(),
                step,
            )?;
            Ok(())
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn download(&self, fetcher: &Fetcher) -> io::Result<Vec<u8>> {
        let pack = self.signed.pack_for(local_target()?)?;
        download(
            &fetcher.0,
            &pack.url,
            staging::MAX_PACK,
            Duration::from_secs(300),
        )
        .await
    }

    /// Carry the running signed release and its installer to an older SSH machine.
    pub async fn installer_media(
        &self,
        home: &Home,
        target: &str,
        fetcher: &Fetcher,
    ) -> io::Result<InstallerMedia> {
        if !self.signed.launches_rust() {
            return Err(io::Error::other("The running release does not start Rust."));
        }
        let pack = self.signed.pack_for(target)?;
        let name = pack.filename()?;
        if matches!(
            name.as_str(),
            "boxes.json" | "kuvo-install" | "kuvo-install-bin"
        ) {
            return Err(io::Error::other("The release has an invalid pack name."));
        }
        let reference = self.signed.reference(pack);
        let held = reference.target()?.folder(home.root()).join("pack");
        let held_ref = reference.clone();
        let cached = tokio::task::spawn_blocking(move || {
            staging::read_release(&held, staging::MAX_PACK)
                .ok()
                .filter(|bytes| held_ref.matches_bytes(bytes))
        })
        .await
        .map_err(io::Error::other)?;
        let bytes = match cached {
            Some(bytes) => bytes,
            None => {
                download(
                    &fetcher.0,
                    &pack.url,
                    staging::MAX_PACK,
                    Duration::from_secs(300),
                )
                .await
                .map_err(|error| io::Error::other(format!("Couldn't download {name}. {error}")))?
            }
        };
        let envelope = self.envelope.clone();
        tokio::task::spawn_blocking(move || {
            if !reference.matches_bytes(&bytes) {
                return Err(io::Error::other("The pack isn't what the release says."));
            }
            let mut archive = tar::Builder::new(Vec::new());
            for (path, bytes) in [
                ("boxes.json", envelope.as_bytes()),
                (
                    "kuvo-install",
                    include_bytes!("../../../resources/install/kuvo-install").as_slice(),
                ),
                (name.as_str(), bytes.as_slice()),
            ] {
                let mut header = tar::Header::new_gnu();
                header.set_mode(0o600);
                header.set_size(bytes.len() as u64);
                archive.append_data(&mut header, path, bytes)?;
            }
            Ok(InstallerMedia {
                pack_name: name,
                pack_sha256: reference.sha256,
                archive: archive.into_inner()?,
            })
        })
        .await
        .map_err(io::Error::other)?
    }

    pub(crate) async fn activate(&self, home: &Home, now: i64) -> io::Result<()> {
        if now < self.switch_at() {
            return Ok(());
        }
        // (Checked again at the switch: what runs here may have changed since it was prepared.)
        self.admitted(home, &trusted_keys(home))?;
        if !self.is_prepared(home)? || stopped(home) || home.run().join("previous").exists() {
            return Ok(());
        }
        let release = self.local()?.target()?;
        files::write_secret(
            &release.folder(home.root()).join("boxes.json"),
            self.envelope.as_bytes(),
        )?;
        if home.root().join(SELECTOR).is_file() {
            crate::Installation::open(home)?.select(release, true).await
        } else {
            shell_switch(home, release).await
        }
    }
}

fn update_folder(home: &Home, name: &str, message: &str) -> io::Result<PathBuf> {
    let updates = home.updates();
    let folder = updates.join(name);
    for path in [&updates, &folder] {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(io::Error::other(message.to_owned()));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(folder)
}

pub struct HeldPack {
    pub candidate: Candidate,
    pub reference: ReleaseRef,
    pub size: usize,
    file: File,
    folder: PathBuf,
    _lease: Option<kuvo_store::locks::FileLock>,
}

impl HeldPack {
    pub fn find(
        home: &Home,
        key: &[String],
        version: &str,
        hash: Option<&str>,
    ) -> io::Result<Option<Self>> {
        let exact = match hash {
            Some(hash) => ReleaseRef {
                version: version.into(),
                sha256: hash.into(),
            }
            .target()
            .ok(),
            None => None,
        };
        let (_, running) = installed(home)?;
        let kept =
            Candidate::kept(home, key).and_then(|candidate| candidate.local().ok()?.target().ok());
        let bridge = (home.updates().join("bridge"), None);
        let root = home.root().canonicalize()?;
        for (folder, target) in [exact, running, kept]
            .into_iter()
            .flatten()
            .filter(|target| target.version() == version)
            .map(|target| (target.folder(home.root()), Some(target)))
            .chain(offer::folders(home, version))
            .chain(std::iter::once(bridge))
        {
            let manifest = folder.join("boxes.json");
            if !manifest.is_file() {
                continue;
            }
            let lease = match target
                .as_ref()
                .map(|release| retirement::share(home.root(), release))
                .transpose()
            {
                Ok(lease) => lease,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) => return Err(error),
            };
            let Some(text) = files::text_of(&manifest) else {
                continue;
            };
            let Ok(candidate) = Candidate::verify(text, key) else {
                continue;
            };
            let local = candidate.local()?;
            if local.version != version
                || target
                    .as_ref()
                    .is_some_and(|target| local.target().ok().as_ref() != Some(target))
            {
                continue;
            }
            let (reference, name) = match hash {
                Some(hash) if hash != local.sha256 => {
                    let Some(pack) = candidate.signed.rust_pack_by_hash(hash) else {
                        continue;
                    };
                    if target.is_none() {
                        continue;
                    }
                    (
                        candidate.signed.reference(pack),
                        format!("relay-pack-{hash}"),
                    )
                }
                _ => (local, "pack".into()),
            };
            let pack = folder.join(&name);
            let Ok(path) = pack.canonicalize() else {
                continue;
            };
            if path
                != root
                    .join(folder.strip_prefix(home.root()).map_err(io::Error::other)?)
                    .join(name)
                || !fs::symlink_metadata(&pack)?.is_file()
            {
                continue;
            }
            let file = File::open(pack)?;
            let size = file.metadata()?.len();
            if size > 0 && size <= staging::MAX_PACK {
                return Ok(Some(Self {
                    candidate,
                    reference,
                    file,
                    folder,
                    size: size as usize,
                    _lease: lease,
                }));
            }
        }
        Ok(None)
    }

    /// A peer may need a different target of the release we already retain.
    /// Keep only signed, verified archives beside that release, never in its bin.
    pub async fn mirror(
        home: &Home,
        key: &[String],
        version: &str,
        hash: &str,
        fetcher: &Fetcher,
    ) -> io::Result<Option<Self>> {
        if let Some(held) = Self::find(home, key, version, Some(hash))? {
            return Ok(Some(held));
        }
        let Some(source) = Self::find(home, key, version, None)? else {
            return Ok(None);
        };
        let Some(pack) = source.candidate.signed.rust_pack_by_hash(hash) else {
            return Ok(None);
        };
        if source._lease.is_none() || source.reference.sha256 == hash {
            return Ok(None);
        }
        let reference = source.candidate.signed.reference(pack);
        let path = source.folder.join(format!("relay-pack-{hash}"));
        let bytes = download(
            &fetcher.0,
            &pack.url,
            staging::MAX_PACK,
            peer_transfer_limit(),
        )
        .await?;
        tokio::task::spawn_blocking(move || {
            if !reference.matches_bytes(&bytes) {
                return Err(not_as_signed());
            }
            files::write_secret(&path, &bytes)?;
            let file = File::open(path)?;
            Ok(Some(Self {
                candidate: source.candidate,
                reference,
                size: bytes.len(),
                file,
                folder: source.folder,
                _lease: source._lease,
            }))
        })
        .await
        .map_err(io::Error::other)?
    }

    /// The whole pack, once it matches its signed manifest.
    pub fn into_verified_bytes(mut self) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::with_capacity(self.size);
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .take(staging::MAX_PACK + 1)
            .read_to_end(&mut bytes)?;
        if self.reference.matches_bytes(&bytes) {
            Ok(bytes)
        } else {
            Err(not_as_signed())
        }
    }
}

/// Why the running release can't give another system its pack.
#[derive(Debug)]
pub enum PackError {
    /// This computer runs no signed release of its own.
    NoRelease,
    /// The release has no pack for that system.
    NotShipped,
    /// The pack isn't kept here and couldn't be downloaded.
    Unreachable,
    /// The manifest's signature or the pack's SHA-256 doesn't check out.
    Refused,
}

/// One target's pack of the running release, checked against its signed manifest.
pub struct VerifiedPack {
    /// The release and the pack's SHA-256, as the manifest names them.
    pub release: ReleaseRef,
    /// The pack's file name at the release's location (`box-….tar.gz`).
    pub name: String,
    /// The signed manifest (`boxes.json`) it was checked against.
    pub envelope: String,
    /// The pack itself.
    pub bytes: Vec<u8>,
}

/// The running release's verified pack for `target`, a pack name such as
/// `x86_64-unknown-linux-musl`: the one this computer holds, one kept beside
/// it, or one downloaded from the release's own location and kept there.
pub async fn release_pack(
    home: &Home,
    key: &[String],
    target: &str,
    fetcher: &Fetcher,
) -> Result<VerifiedPack, PackError> {
    let running = installed(home)
        .ok()
        .and_then(|(_, running)| running)
        .ok_or(PackError::NoRelease)?;
    let envelope = installed_envelope(home, &running).ok_or(PackError::NoRelease)?;
    let candidate = Candidate::verify(envelope, key).map_err(|_| PackError::Refused)?;
    let pack = candidate
        .signed
        .launches_rust()
        .then(|| candidate.signed.pack_for(target).ok())
        .flatten()
        .ok_or(PackError::NotShipped)?;
    let name = pack.filename().map_err(|_| PackError::Refused)?;
    let release = candidate.signed.reference(pack);
    let (version, hash) = (release.version.as_str(), release.sha256.as_str());
    for _ in 0..2 {
        let held = HeldPack::mirror(home, key, version, hash, fetcher)
            .await
            .map_err(|error| match error.kind() {
                io::ErrorKind::InvalidData => PackError::Refused,
                _ => PackError::Unreachable,
            })?
            .ok_or(PackError::NoRelease)?;
        let kept = held.folder.join(format!("relay-pack-{hash}"));
        match tokio::task::spawn_blocking(move || held.into_verified_bytes()).await {
            Ok(Ok(bytes)) => {
                return Ok(VerifiedPack {
                    envelope: candidate.envelope().to_owned(),
                    release,
                    name,
                    bytes,
                });
            }
            // A kept copy that no longer matches is fetched again once.
            _ if kept.is_file() => {
                files::remove_file_synced(&kept).map_err(|_| PackError::Refused)?
            }
            _ => break,
        }
    }
    Err(PackError::Refused)
}

/// The keys a release may be signed with here; a test's own home may name its own.
pub fn trusted_keys(home: &Home) -> Vec<String> {
    let fixture = std::env::var("KUVO_TEST_RELEASE_KEY")
        .ok()
        .filter(|_| crate::prepare_command::is_scratch(home).unwrap_or(false));
    crate::manifest::update_keys(fixture.as_deref())
}

fn not_as_signed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "The pack isn't what the release says.",
    )
}

/// The old updater kept a manual engine-data copy for thirty days. These
/// are not rollback or release directories and are never used to launch.
pub fn prune_engine_backups_until(home: &Home) -> io::Result<Option<SystemTime>> {
    const RETIRED: &str = ".retired-engine-backup-";
    const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);
    let folder = home.updates().join("backups");
    let actual = match folder.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    if actual != home.root().canonicalize()?.join("updates/backups") {
        return Ok(None);
    }
    let _lock = kuvo_store::locks::try_file_lock(&home.run().join(".engine-backups.lock"))?;
    // Compare file modification times at their native precision.
    let now = SystemTime::now();
    let mut next = None;
    let entries = fs::read_dir(&folder)?.collect::<io::Result<Vec<_>>>()?;
    for entry in entries {
        let path = entry.path();
        if entry.file_name().to_string_lossy().starts_with(RETIRED) && entry.file_type()?.is_dir() {
            files::remove_tree_synced(&path)?;
            continue;
        }
        let modified = fs::symlink_metadata(&path)?.modified()?;
        if now.duration_since(modified).is_ok_and(|age| age > KEEP) {
            let retired = tempfile::Builder::new()
                .prefix(RETIRED)
                .tempdir_in(&folder)?
                .keep();
            files::replace_synced(&path, &retired.join("backup"))?;
            files::remove_tree_synced(&retired)?;
        } else if let Some(at) = modified.checked_add(KEEP + Duration::from_secs(1)) {
            next = Some(next.map_or(at, |prior: SystemTime| prior.min(at)));
        }
    }
    Ok(next)
}

pub fn stopped(home: &Home) -> bool {
    ["off", "paused", "stopped"]
        .iter()
        .any(|name| home.run().join(name).exists())
}

/// The durable selection, including a release still on trial.
pub fn selected(home: &Home) -> io::Result<Option<Release>> {
    Ok(Release::read(&home.root().join(SELECTOR))?
        .or_else(|| fs::read_link(home.bin()).ok()?.to_str()?.parse().ok()))
}

/// The pack this process was started from. Never infer it from a selector
/// alone: the old resident may still be answering during a switch.
pub fn resident_pack(home: &Home, keys: &[String]) -> Option<Release> {
    let release = selected(home).ok()??;
    let program = std::env::current_exe().ok()?.canonicalize().ok()?;
    if release.executable(home.root()).canonicalize().ok()? != program {
        return None;
    }
    let signed = Candidate::verify(installed_envelope(home, &release)?, keys).ok()?;
    (signed.local().ok()?.target().ok()? == release).then_some(release)
}

pub fn trial_release(home: &Home) -> io::Result<Option<Release>> {
    let Some(previous) = Release::read(&home.run().join("previous"))? else {
        return Ok(None);
    };
    Ok(selected(home)?.filter(|next| next != &previous))
}

pub fn installed(home: &Home) -> io::Result<(Option<String>, Option<Release>)> {
    let selected = selected(home)?;
    let working = Release::read(&home.run().join("previous"))?.or(selected);
    let version = working
        .as_ref()
        .map(|working| working.version().to_owned())
        .or_else(|| {
            files::text_of(&home.bin().join("box-version"))
                .map(|version| version.trim().to_owned())
                .filter(|version| version_order(version).is_some())
        });
    Ok((version, working))
}

pub fn installed_envelope(home: &Home, release: &Release) -> Option<String> {
    files::text_of(&release.folder(home.root()).join("boxes.json"))
}

#[derive(Default, Clone)]
pub struct Fetcher(reqwest::Client);

/// A checked feed can name the running version or a release not for sharing.
/// Only a shareable signed release can become a fleet candidate.
pub struct FeedRelease(Candidate);

impl FeedRelease {
    pub(crate) fn for_repair(self) -> Candidate {
        self.0
    }
    pub fn version(&self) -> &str {
        self.0.version()
    }
    pub fn newer_than(&self, version: Option<&str>) -> bool {
        self.0.newer_than(version)
    }
    pub fn into_shared(self) -> io::Result<Candidate> {
        if !self.0.signed.spreads() {
            return Err(io::Error::other(
                "This release cannot be shared with your setup.",
            ));
        }
        Ok(self.0)
    }
}

impl Fetcher {
    pub async fn check(&self, url: &str, key: &[String]) -> io::Result<Option<FeedRelease>> {
        let bytes =
            match download(&self.0, url, staging::MAX_ENVELOPE, Duration::from_secs(30)).await {
                Ok(bytes) => bytes,
                Err(error) if response_status(&error) == Some(reqwest::StatusCode::NOT_FOUND) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            };
        Candidate::verify_signed(String::from_utf8(bytes).map_err(io::Error::other)?, key)
            .map(|candidate| Some(FeedRelease(candidate)))
    }
}

fn response_status(error: &io::Error) -> Option<reqwest::StatusCode> {
    error.get_ref()?.downcast_ref::<reqwest::Error>()?.status()
}

pub fn release_error_message(error: &io::Error) -> String {
    response_status(error).map_or_else(
        || error.to_string(),
        |status| format!("It answered {}.", status.as_u16()),
    )
}

async fn download(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    timeout: Duration,
) -> io::Result<Vec<u8>> {
    for wait in [Duration::from_secs(5), Duration::from_secs(20)] {
        match download_once(client, url, max, timeout).await {
            Err(DownloadError::Request(error)) if retry_download(&error) => {
                tokio::time::sleep(wait).await;
            }
            result => return result.map_err(DownloadError::into_io),
        }
    }
    download_once(client, url, max, timeout)
        .await
        .map_err(DownloadError::into_io)
}

fn retry_download(error: &reqwest::Error) -> bool {
    error.status().map_or(!error.is_builder(), |status| {
        status.is_server_error()
            || matches!(
                status,
                reqwest::StatusCode::REQUEST_TIMEOUT | reqwest::StatusCode::TOO_MANY_REQUESTS
            )
    })
}

enum DownloadError {
    Request(reqwest::Error),
    Local(io::Error),
    TooLarge,
}

impl DownloadError {
    fn into_io(self) -> io::Error {
        match self {
            Self::Request(source) => io::Error::other(source),
            Self::Local(source) => source,
            Self::TooLarge => io::Error::other("It's larger than a release can be."),
        }
    }
}

async fn download_once(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    timeout: Duration,
) -> Result<Vec<u8>, DownloadError> {
    let mut bytes = Vec::new();
    download_once_into(client, url, max, timeout, &mut bytes).await?;
    Ok(bytes)
}

async fn download_once_into(
    client: &reqwest::Client,
    url: &str,
    max: u64,
    timeout: Duration,
    output: &mut (impl Write + Send),
) -> Result<(), DownloadError> {
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(DownloadError::Request)?;
    let mut size = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(DownloadError::Request)? {
        size = size.saturating_add(chunk.len() as u64);
        if size > max {
            return Err(DownloadError::TooLarge);
        }
        output.write_all(&chunk).map_err(DownloadError::Local)?;
    }
    Ok(())
}

#[cfg(unix)]
async fn shell_switch(home: &Home, target: Release) -> io::Result<()> {
    let _stage = crate::lease::Lease::take(home, crate::lease::STAGING)?;
    target.validate(home.root())?;
    // The detached keeper command must outlive the outgoing resident.
    let root = home
        .root()
        .parent()
        .filter(|root| home.root() == root.join(".kuvo-code"))
        .ok_or_else(|| io::Error::other("This keeper doesn’t run from Kuvo’s home folder."))?;
    let current = fs::read_link(home.bin())?;
    let current: Release = current
        .to_str()
        .ok_or_else(|| io::Error::other("Invalid bin link"))?
        .parse()?;
    if version_order(target.version()) <= version_order(current.version()) {
        return Ok(());
    }
    let keeper = crate::shell_keeper(&home.root().join(target.to_string()));
    // COMPAT(2027-03-11): The staged shell keeper checks engine compatibility under its own
    // switch lock. Permit a restart if necessary rather than rejecting a
    // changed engine pin or plugin forever. No synchronous preflight can
    // strand the independent updater.
    // Goes when all supported peers, clients and rollback releases use the replacement.
    let previous = home.run().join("previous");
    files::write_new(&previous, current.to_string().as_bytes())?;
    if let Err(error) = update_status::mark_shell_trial(home, &current, &target) {
        eprintln!("Recording the shell keeper trial: {error}");
    }
    // Identify the outgoing resident, not this separate updater. Its coding
    // agents continue under the next resident.
    let resident_pid = files::read(&home.run().join("serve.json"))
        .ok()
        .flatten()
        .and_then(|bytes| serde_json::from_slice::<kuvo_server::ServeRecord>(&bytes).ok())
        .map(|record| record.pid);
    if let Some(pid) = resident_pid
        && let Ok(Some(resident)) = kuvo_os::process::ProcessIdentity::read(pid)
        && let Ok(expected) = current.executable(home.root()).canonicalize()
        && resident
            .executable_path()
            .ok()
            .flatten()
            .and_then(|path| path.canonicalize().ok())
            .as_ref()
            == Some(&expected)
    {
        if let Err(error) = crate::worker::announce_next(&home.run(), &resident) {
            // A verified live resident needs the handover marker to preserve
            // its agents. Retry rather than interrupting an ordinary switch.
            files::remove_file_synced(&previous)?;
            return Err(error);
        }
    }
    let mut command = kuvo_os::process::Spawn::new("/bin/sh", std::env::vars_os().collect());
    command
        .env
        .insert("HOME".into(), root.as_os_str().to_owned());
    command.cwd = Some(home.root().to_owned());
    command.args = vec![
        keeper.into_os_string(),
        "stop".into(),
        "--switch".into(),
        target.to_string().into(),
        "restart".into(),
    ];
    match command.spawn() {
        Ok(mut child) => child.leave_running_on_drop(),
        Err(error) => {
            if let Err(cleanup) = crate::worker::withdraw_next(&home.run()) {
                eprintln!("Removing the outgoing resident record: {cleanup}");
            }
            files::remove_file_synced(&previous)?;
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(not(unix))]
async fn shell_switch(_home: &Home, _target: Release) -> io::Result<()> {
    Err(io::Error::other(
        "The keeper has not selected its first release.",
    ))
}

pub fn checked_home(home: &Home, profile: &Path) -> bool {
    home.root() == profile.join(".kuvo-code")
}

#[cfg(test)]
mod tests {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use serde_json::{Value, json};

    use super::Candidate;

    fn signed(signer: &SigningKey, body: &Value) -> String {
        let manifest = serde_json::to_vec(body).unwrap();
        let mut message = b"kuvo-box v1\n".to_vec();
        message.extend_from_slice(&manifest);
        json!({
            "key": STANDARD.encode(signer.verifying_key().as_bytes()),
            "manifest": STANDARD.encode(&manifest),
            "signature": STANDARD.encode(signer.sign(&message).to_bytes()),
        })
        .to_string()
    }

    fn pack(name: &str) -> Value {
        json!({"url": format!("http://127.0.0.1:9/{name}.tar.gz"), "sha256": "ab".repeat(32)})
    }

    #[test]
    fn releases_signed_by_either_pin_are_admitted_and_other_keys_are_refused() {
        let primary = SigningKey::from_bytes(&[7; 32]);
        let offline = SigningKey::from_bytes(&[8; 32]);
        let stranger = SigningKey::from_bytes(&[9; 32]);
        let keys = [primary.verifying_key(), offline.verifying_key()]
            .map(|key| STANDARD.encode(key.as_bytes()));
        let here = crate::manifest::local_target().unwrap();
        let release = json!({"kuvo": "box/1", "version": "0.8.1", "engine": "2.2.6", "spreads": true,
            "launch": "rust", "pack": pack("box"), "packs": {here: pack(here)}});
        let admit = |signer| Candidate::verify(signed(signer, &release), &keys);
        assert!(admit(&primary).is_ok(), "primary release");
        assert!(admit(&offline).is_ok(), "offline rotation");
        assert!(admit(&stranger).is_err(), "unknown signer");
        for signer in [&primary, &offline] {
            let candidate = admit(signer).unwrap();
            assert!(candidate.newer_than(Some("0.8.0")));
            assert!(!candidate.newer_than(Some("0.8.1")), "replay");
            assert!(!candidate.newer_than(Some("0.8.2")), "downgrade");
        }
        assert!(
            Candidate::verify(signed(&primary, &release), &keys[1..]).is_err(),
            "a removed key is no longer trusted"
        );
    }

    #[test]
    fn both_release_pins_are_present_and_a_fixture_replaces_them() {
        use crate::manifest::{UPDATE_KEYS, update_keys};
        let pins = update_keys(None);
        assert_eq!(
            pins,
            UPDATE_KEYS
                .iter()
                .copied()
                .filter(|key| !key.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        );
        assert_eq!(pins.len(), 2);
        let fixture = STANDARD.encode(SigningKey::from_bytes(&[10; 32]).verifying_key().as_bytes());
        assert_eq!(update_keys(Some(&fixture)), vec![fixture]);
    }

    #[test]
    fn a_release_names_the_app_for_each_target_and_one_it_cant_name_never_stops_the_box() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let here = crate::manifest::local_target().unwrap();
        let release = |apps: Option<Value>| {
            let mut body = json!({"kuvo": "box/1", "version": "0.8.1", "engine": "2.2.6", "spreads": true,
                "launch": "rust", "pack": pack("box"), "packs": {here: pack(here)}});
            if let Some(apps) = apps {
                body["apps"] = apps;
            }
            Candidate::verify(signed(&signer, &body), &key).expect("the box takes it")
        };
        let app = json!({"url": "https://example.invalid/app.tar.gz", "sha256": "cd".repeat(32), "size": 31_000_000, "unpacked": 58_000_000});
        let taken = release(Some(json!({here: app}))).app().expect("its app");
        assert_eq!((taken.sha256, taken.size), ("cd".repeat(32), 31_000_000));
        assert_eq!(release(None).app(), None, "a release from before apps");
        assert_eq!(release(Some(json!({"another-target": app}))).app(), None);
        let with = |field: &str, value: Value| {
            let mut app = app.clone();
            app[field] = value;
            json!({here: app})
        };
        for (field, limit) in [("size", 1_000_000_000_u64), ("unpacked", 3_000_000_000)] {
            assert!(release(Some(with(field, json!(limit)))).app().is_some());
            assert_eq!(release(Some(with(field, json!(limit + 1)))).app(), None);
        }
        for wrong in [
            json!("apps"),
            json!({here: "app"}),
            with("sha256", json!("short")),
            with("size", json!(0)),
            with("size", json!(u64::MAX)),
            with("size", json!("31")),
            with("unpacked", json!(0)),
            with("url", json!("file:///etc/passwd")),
        ] {
            assert_eq!(release(Some(wrong.clone())).app(), None, "{wrong}");
        }
    }

    #[test]
    fn a_computer_runs_a_release_by_its_build_not_its_version_name() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let digest = |byte: &str| byte.repeat(32);
        let pack = |name: &str, byte: &str| json!({"url": format!("http://127.0.0.1:9/{name}.tar.gz"), "sha256": digest(byte)});
        let linux = "x86_64-unknown-linux-musl";
        let rust = json!({"kuvo": "box/1", "version": "0.8.0-beta.53", "engine": "2.2.6", "spreads": true,
            "launch": "rust", "pack": pack("box", "c0"), "packs": {linux: pack(linux, "a1")}});
        let rust = Candidate::verify(signed(&signer, &rust), &key).unwrap();
        let same = Some("0.8.0-beta.53");
        // The TypeScript box on the compatibility step names the same version: not there yet.
        assert!(!rust.runs_on(same, None, Some(&digest("c0"))));
        assert!(rust.runs_on(same, Some(linux), Some(&digest("a1"))));
        // Another build under the same name, or one that doesn't say what it runs.
        assert!(!rust.runs_on(same, Some(linux), Some(&digest("0f"))));
        assert!(!rust.runs_on(same, Some(linux), None));
        assert!(!rust.runs_on(
            same,
            Some("aarch64-unknown-linux-musl"),
            Some(&digest("a1"))
        ));
        assert!(rust.runs_on(Some("0.8.0-beta.54"), None, None));
        assert!(!rust.runs_on(Some("0.8.0-beta.52"), Some(linux), Some(&digest("a1"))));
        assert!(!rust.runs_on(None, Some(linux), Some(&digest("a1"))));
        // An earlier release has one pack, whatever runs it.
        let typescript = json!({"kuvo": "box/1", "version": "0.8.0-beta.49", "engine": "2.2.6",
            "spreads": true, "pack": pack("box", "c0")});
        let typescript = Candidate::verify(signed(&signer, &typescript), &key).unwrap();
        assert!(typescript.runs_on(Some("0.8.0-beta.49"), None, Some(&digest("c0"))));
        assert!(!typescript.runs_on(Some("0.8.0-beta.49"), None, Some(&digest("a1"))));
    }

    #[test]
    fn an_update_keeps_the_typescript_bridge_only_where_it_runs() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let engines = |system: &str| json!({system: {"x86_64": {"url": "https://example.invalid/e.tgz", "integrity": "sha512-x"}}});
        // The TypeScript bridge as releases carry it: one pack, engines for macOS and Linux only.
        let mut bridge = json!({"kuvo": "box/1", "version": "0.8.0-beta.49", "engine": "2.2.6",
            "spreads": true, "pack": pack("bridge")});
        for system in ["linux", "darwin"] {
            bridge[system] = engines(system)[system].clone();
        }
        let targets = [
            "x86_64-unknown-linux-musl",
            "x86_64-apple-darwin",
            "x86_64-pc-windows-gnullvm",
        ];
        let release = json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "spreads": true,
            "launch": "rust", "pack": pack("box"), "bridge": signed(&signer, &bridge),
            "packs": targets.map(|target| (target.to_owned(), pack(target))).into_iter().collect::<serde_json::Map<_, _>>(),
            "linux": bridge["linux"], "darwin": bridge["darwin"], "windows": engines("windows")["windows"]});
        let candidate = Candidate::verify(signed(&signer, &release), &key).unwrap();
        // Its address is never reached: a Windows update has nothing of it to fetch.
        assert!(
            candidate
                .bridge_for(&key, "x86_64-pc-windows-gnullvm")
                .unwrap()
                .is_none()
        );
        for target in ["x86_64-unknown-linux-musl", "x86_64-apple-darwin"] {
            let kept = candidate
                .bridge_for(&key, target)
                .unwrap()
                .expect("the bridge runs there");
            assert_eq!(kept.version(), "0.8.0-beta.49");
        }
    }

    #[test]
    fn a_signed_schedule_cannot_be_changed_without_resigning() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let here = crate::manifest::local_target().unwrap();
        let release = json!({"kuvo":"box/1","version":"0.8.0","engine":"2.2.6","spreads":true,
            "launch":"rust","pack":pack("box"),"packs":{here:pack(here)},
            "switchAt":"2026-12-04T13:15:00Z"});
        let envelope = signed(&signer, &release);
        let candidate = Candidate::verify(envelope.clone(), &key).unwrap();
        assert_eq!(
            candidate.switch_at(),
            "2026-12-04T13:15:00Z"
                .parse::<jiff::Timestamp>()
                .unwrap()
                .as_millisecond()
        );
        let mut tampered: Value = serde_json::from_str(&envelope).unwrap();
        let mut changed = release.clone();
        changed["switchAt"] = json!("2026-12-04T13:00:00Z");
        tampered["manifest"] = json!(STANDARD.encode(serde_json::to_vec(&changed).unwrap()));
        assert!(Candidate::verify(tampered.to_string(), &key).is_err());
        let mut at_once = release.clone();
        at_once.as_object_mut().unwrap().remove("switchAt");
        assert_eq!(Candidate::verify(signed(&signer, &at_once), &key).unwrap().switch_at(), 0);
        for unreadable in [json!("soon"), json!(""), json!(1), Value::Null] {
            let mut release = release.clone();
            release["switchAt"] = unreadable.clone();
            assert!(Candidate::verify(signed(&signer, &release), &key).is_err(), "{unreadable}");
        }
    }
}
