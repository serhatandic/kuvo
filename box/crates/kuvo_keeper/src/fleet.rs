//! Preparation and activation of a signed fleet release.

use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, SystemTime},
};

use kuvo_store::{files, home::Home};
use serde::{Deserialize, Serialize};

use crate::{
    Command, Release, SELECTOR, execute,
    manifest::{ReleaseRef, SignedRelease, local_target, sha256},
    prepare_command::version_order,
    read_record, read_state, retirement, staging, update_status,
};

mod offer;

const STAGE_WAIT: i64 = 300_000;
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
    pub fn old_enough_for_automatic_check(&self) -> bool {
        self.signed.released().is_some_and(|release| {
            jiff::Timestamp::now()
                .as_millisecond()
                .saturating_sub(release.as_millisecond())
                >= 3 * 86_400_000
        })
    }
    pub fn newer_than(&self, version: Option<&str>) -> bool {
        version_order(self.version()) > version.and_then(version_order)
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

    /// Keep the last TypeScript release available for computers that missed it.
    pub fn held_bridge(&self, home: &Home) -> io::Result<bool> {
        let folder = bridge_folder(home)?;
        Ok(
            files::read(&folder.join("boxes.json"))?.as_deref() == Some(self.envelope.as_bytes())
                && fs::symlink_metadata(folder.join("pack"))
                    .is_ok_and(|entry| entry.is_file() && entry.len() <= staging::MAX_PACK),
        )
    }

    pub async fn retain_bridge(&self, home: &Home, fetcher: &Fetcher) -> io::Result<()> {
        if self.held_bridge(home)? {
            return Ok(());
        }
        let reference = self.local()?;
        let pack = self.signed.pack_for(local_target()?)?;
        let file = pack.filename()?;
        let prior = ["running", "release", "previous-choice"]
            .into_iter()
            .find_map(|name| {
                let folder = home.updates().join(name);
                let manifest = files::text_of(&folder.join("boxes.json"))?;
                (manifest.trim() == self.envelope.trim()).then(|| folder.join(&file))
            });
        let bytes = match prior {
            Some(path) => match staging::read_release(&path, staging::MAX_PACK) {
                Ok(bytes) if reference.matches_bytes(&bytes) => bytes,
                _ => self.download(fetcher).await?,
            },
            None => self.download(fetcher).await?,
        };
        if !reference.matches_bytes(&bytes) {
            return Err(io::Error::other(
                "The TypeScript bridge doesn't match its signed manifest.",
            ));
        }
        let folder = bridge_folder(home)?;
        files::write_secret(&folder.join("pack"), &bytes)?;
        files::write_secret(&folder.join("boxes.json"), self.envelope.as_bytes())
    }

    pub fn receive_offer(home: &Home, source: &Path, key: &[String]) -> io::Result<()> {
        offer::receive(home, source, key)
    }

    /// Fetched from the feed by a computer that isn't the main: kept as an offer, with its pack,
    /// for the main to take (and pull from here) when it can't reach the feed itself.
    pub async fn offer_fetched(&self, home: &Home, key: &[String], fetcher: &Fetcher) -> io::Result<()> {
        let pack = self.download(fetcher).await?;
        let (home, key, candidate) = (home.clone(), key.to_owned(), self.clone());
        tokio::task::spawn_blocking(move || offer::take(&home, &key, &candidate, |_| Ok(pack)))
            .await
            .map_err(io::Error::other)?
    }

    pub fn offered(home: &Home, key: &[String]) -> Option<Self> {
        offer::latest(home, key)
    }

    pub fn kept(home: &Home, key: &[String]) -> Option<Self> {
        let envelope = files::text_of(&home.updates().join("release/boxes.json"))?;
        Self::verify(envelope, key).ok()
    }

    /// Keep reporting an already prepared release while the main computer cannot tell us its choice.
    pub fn prepared_while_waiting(
        home: &Home,
        key: &[String],
        installed: &str,
    ) -> io::Result<Option<Self>> {
        let Some(candidate) =
            Self::kept(home, key).filter(|candidate| candidate.newer_than(Some(installed)))
        else {
            return Ok(None);
        };
        if candidate.is_prepared(home)? {
            Ok(Some(candidate))
        } else {
            Ok(None)
        }
    }

    pub fn keep(&self, home: &Home) -> io::Result<()> {
        let path = home.updates().join("release/boxes.json");
        if files::read(&path)?.as_deref() == Some(self.envelope.as_bytes()) {
            return Ok(());
        }
        files::write_secret(&path, self.envelope.as_bytes())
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
                .await?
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

    pub async fn prepare(
        self,
        home: Home,
        bytes: Vec<u8>,
        step: impl Fn(update_status::Step) + Send + 'static,
    ) -> io::Result<()> {
        tokio::task::spawn_blocking(move || {
            staging::prepare(
                &home,
                &self.signed,
                local_target()?,
                &bytes,
                self.envelope.as_bytes(),
                step,
            )?;
            Ok(())
        })
        .await
        .map_err(io::Error::other)?
    }

    pub fn primary_may_switch(
        &self,
        home: &Home,
        now: i64,
        ready_count: usize,
        reachable: usize,
    ) -> io::Result<bool> {
        #[derive(Deserialize, Serialize)]
        struct Clock {
            release: String,
            at: i64,
        }
        let path = home.run().join("fleet-stage-clock.json");
        let release = sha256(self.envelope.as_bytes());
        let local = self.is_prepared(home)?;
        if !local && ready_count == 0 {
            return Ok(false);
        }
        // (A TypeScript main computer kept its wait under the release's version and pack.)
        let clock = match read_state::<Clock>(&path)? {
            Some(clock) if clock.release == release => clock,
            _ => {
                let clock = Clock { release, at: now };
                files::write_secret(&path, &serde_json::to_vec(&clock)?)?;
                clock
            }
        };
        Ok(local && (ready_count == reachable || now.saturating_sub(clock.at) >= STAGE_WAIT))
    }

    pub async fn activate(&self, home: &Home) -> io::Result<()> {
        if !self.is_prepared(home)? || stopped(home) || home.run().join("previous").exists() {
            return Ok(());
        }
        let release = self.local()?.target()?;
        files::write_secret(
            &release.folder(home.root()).join("boxes.json"),
            self.envelope.as_bytes(),
        )?;
        if home.root().join(SELECTOR).is_file() {
            execute(
                home,
                Default::default(),
                Command::Select(release),
                std::future::pending(),
            )
            .await
        } else {
            shell_switch(home, release).await
        }
    }
}

fn bridge_folder(home: &Home) -> io::Result<PathBuf> {
    update_folder(
        home,
        "bridge",
        "The TypeScript bridge folder is not a directory.",
    )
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

pub const PACK_PART: usize = 30_000;

pub struct HeldPack {
    pub candidate: Candidate,
    pub reference: ReleaseRef,
    pub size: usize,
    file: File,
    folder: PathBuf,
    _lease: Option<File>,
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

    pub fn part(&mut self, index: usize) -> io::Result<Option<Vec<u8>>> {
        let Some(start) = index
            .checked_mul(PACK_PART)
            .filter(|start| *start < self.size)
        else {
            return Ok(None);
        };
        let mut bytes = vec![0; (self.size - start).min(PACK_PART)];
        self.file.seek(SeekFrom::Start(start as u64))?;
        self.file.read_exact(&mut bytes)?;
        Ok(Some(bytes))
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
    pub fn old_enough_for_automatic_check(&self) -> bool {
        self.0.old_enough_for_automatic_check()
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
    TooLarge,
}

impl DownloadError {
    fn into_io(self) -> io::Error {
        match self {
            Self::Request(source) => io::Error::other(source),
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
    let mut response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(DownloadError::Request)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(DownloadError::Request)? {
        if (bytes.len() + chunk.len()) as u64 > max {
            return Err(DownloadError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(unix)]
async fn shell_switch(home: &Home, target: Release) -> io::Result<()> {
    let _stage = kuvo_store::locks::try_file_lock(&home.run().join(".release-staging.lock"))?;
    target.validate(home.root())?;
    // The detached keeper command must outlive the outgoing resident. Only
    // ask to keep workers after the keeper itself has confirmed compatibility.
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
    if current == target {
        return Ok(());
    }
    let keeper = crate::shell_keeper(&home.root().join(target.to_string()));
    let checked = std::process::Command::new("/bin/sh")
        .arg(&keeper)
        .args(["switch-engine", &target.to_string()])
        .env("HOME", root)
        .output()?;
    if !checked.status.success() || checked.stdout != b"keep\n" {
        return Err(io::Error::other(
            "The update is waiting for an engine handover.",
        ));
    }
    let previous = home.run().join("previous");
    files::write_new(&previous, current.to_string().as_bytes())?;
    if let Err(error) = update_status::mark_shell_trial(home, &current, &target) {
        eprintln!("Recording the shell keeper trial: {error}");
    }
    // This resident (the switch runs in it) makes way for the next: its coding agents go on.
    if let Some(resident) = kuvo_os::process::ProcessIdentity::read(std::process::id())? {
        crate::worker::announce_next(&home.run(), &resident)?;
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
        "keep".into(),
    ];
    match command.spawn() {
        Ok(mut child) => child.leave_running_on_drop(),
        Err(error) => {
            crate::worker::withdraw_next(&home.run())?;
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
    fn the_release_pins_exclude_empty_slots_and_a_fixture_replaces_them() {
        use crate::manifest::{UPDATE_KEYS, update_keys};
        let pins = update_keys(None);
        assert_eq!(
            pins,
            UPDATE_KEYS.iter().copied().filter(|key| !key.is_empty()).map(str::to_owned).collect::<Vec<_>>()
        );
        assert!(!pins.is_empty());
        let fixture = STANDARD.encode(SigningKey::from_bytes(&[10; 32]).verifying_key().as_bytes());
        assert_eq!(update_keys(Some(&fixture)), vec![fixture]);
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
    fn a_member_stays_ready_while_the_main_switches() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let here = crate::manifest::local_target().unwrap();
        let release = json!({"kuvo": "box/1", "version": "0.8.1", "engine": "2.2.6", "spreads": true,
            "launch": "rust", "pack": pack("box"), "packs": {here: pack(here)}});
        let candidate = Candidate::verify(signed(&signer, &release), &key).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let home = kuvo_store::home::Home::new(folder.path().join(".kuvo-code")).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        std::fs::create_dir_all(home.updates().join("release")).unwrap();
        candidate.keep(&home).unwrap();
        // A signed choice alone isn't readiness.
        assert!(
            Candidate::prepared_while_waiting(&home, &key, "0.8.0")
                .unwrap()
                .is_none()
        );
        let local = candidate.local().unwrap();
        let target = local.target().unwrap();
        std::fs::create_dir_all(target.executable(home.root()).parent().unwrap()).unwrap();
        std::fs::write(target.executable(home.root()), b"fixture").unwrap();
        std::fs::write(
            target.folder(home.root()).join("box.json"),
            release.to_string(),
        )
        .unwrap();
        std::fs::write(
            home.run().join("fleet-ready.json"),
            serde_json::to_vec(&local).unwrap(),
        )
        .unwrap();
        assert!(candidate.is_prepared(&home).unwrap());
        // When the main restarts without announcing a signed choice yet, a member still
        // has exactly the pack it already prepared, and advertises it until the main returns.
        let still_ready = Candidate::prepared_while_waiting(&home, &key, "0.8.0")
            .unwrap()
            .unwrap();
        assert_eq!(still_ready.local().unwrap(), local);
        assert!(still_ready.is_prepared(&home).unwrap());
        // After this version is installed, the ready marker is no longer a pending release.
        assert!(
            Candidate::prepared_while_waiting(&home, &key, "0.8.1")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn a_main_computers_wait_survives_the_clock_the_typescript_box_left() {
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = [STANDARD.encode(signer.verifying_key().as_bytes())];
        let here = crate::manifest::local_target().unwrap();
        let release = json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "spreads": true,
            "launch": "rust", "pack": pack("box"), "packs": {here: pack(here)}});
        let candidate = Candidate::verify(signed(&signer, &release), &key).unwrap();
        let folder = tempfile::tempdir().unwrap();
        let home = kuvo_store::home::Home::new(folder.path().join(".kuvo-code")).unwrap();
        std::fs::create_dir_all(home.run()).unwrap();
        // A TypeScript main computer kept its wait under the release's version and pack.
        let clock = home.run().join("fleet-stage-clock.json");
        std::fs::write(&clock, r#"{"version":"0.8.0","sha256":"ab","at":1000}"#).unwrap();
        // Not ready here, one other computer ready: the round goes on, waiting.
        assert!(!candidate.primary_may_switch(&home, 5_000, 1, 2).unwrap());
        let kept: Value = serde_json::from_slice(&std::fs::read(&clock).unwrap()).unwrap();
        assert_eq!(kept["at"], 5_000, "the wait starts again from this round");
        std::fs::write(&clock, b"{").unwrap();
        assert!(!candidate.primary_may_switch(&home, 6_000, 1, 2).unwrap());
        let rebuilt: Value = serde_json::from_slice(&std::fs::read(&clock).unwrap()).unwrap();
        assert_eq!(rebuilt["at"], 6_000);
        assert_eq!(rebuilt["release"], kept["release"]);
    }
}
