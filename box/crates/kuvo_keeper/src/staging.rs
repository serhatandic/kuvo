//! Verify a target pack and publish its complete installable directory in one rename.

mod repair;
pub use repair::{repair_selected, repair_with_fetch};

use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{self, Cursor, Read, Seek, SeekFrom, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use flate2::read::GzDecoder;
use kuvo_store::{files, format::ObjectFormat, home::Home};
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::{
    Release, SELECTOR,
    manifest::{ReleaseRef, SignedRelease, sha256},
};

pub const MAX_ENVELOPE: u64 = 1_000_000;
/// A release's signed record (its manifest and signature), kept with it: what says which pack the
/// computer runs.
pub const SIGNED: &str = "boxes.json";
pub const MAX_PACK: u64 = 100_000_000;
const MAX_EXPANDED: u64 = 500_000_000;
const DAMAGED: &str = "The release's files aren't what it says.";

/// COMPAT(0.7 files): [review 2027-03-11] a Kuvo Code 0.7 Mac whose phone link is on copies its own bridge over
/// `bin/kuvo-link.js` (`cat >"$f.new" && mv -f "$f.new" "$f"`) and runs its `setup`, which points
/// the computer's link at that Mac's relay and name and starts a bridge as this computer. With a
/// folder in the copy's place, the copy fails before anything is written and the Mac goes no
/// further; the rest of its visit is as before. Goes on the user's word, once no Mac from before
/// 1.0 connects.
#[cfg(unix)]
pub(crate) fn keep_bridge_place(bin: &Path) -> io::Result<()> {
    let place = bin.join("kuvo-link.js.new");
    match fs::symlink_metadata(&place) {
        Ok(meta) if meta.is_dir() => return Ok(()),
        Ok(_) => files::remove_file_synced(&place)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    files::create_private_dirs(&place)
}

#[cfg(not(unix))]
pub(crate) fn keep_bridge_place(_: &Path) -> io::Result<()> {
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contents {
    kuvo: String,
    version: String,
    // COMPAT(2027-03-11): old release receipts and pack readers. Remove when those readers retire.
    #[serde(default)]
    engine: String,
    launch: String,
    files: BTreeMap<String, String>,
    #[serde(default)]
    bundles: BTreeMap<String, BTreeMap<String, String>>,
    // COMPAT(2027-03-11): retained for old rollback readers, not consulted when staging a Rust release.
    // Remove these metadata fields once no supported rollback reader requires them.
    #[serde(default)]
    engines: Vec<String>,
    #[serde(default)]
    downgrade_safe: bool,
}

pub fn read_release(path: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let unreadable = || io::Error::other("That release can't be read.");
    let file = File::open(path).map_err(|_| unreadable())?;
    let metadata = file.metadata().map_err(|_| unreadable())?;
    if !metadata.is_file() || metadata.len() > limit {
        return Err(unreadable());
    }
    let mut bytes = Vec::new();
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > limit {
        return Err(unreadable());
    }
    Ok(bytes)
}

/// Verify the signed media carried by the installer before reporting its status.
pub fn check_install_media(_home: &Home, source: &Path, key: &[String]) -> io::Result<SignedRelease> {
    let checked: io::Result<SignedRelease> = (|| {
        let envelope = read_release(&source.join("boxes.json"), MAX_ENVELOPE)?;
        let signed = SignedRelease::verify(&envelope, key)?;
        if !signed.launches_rust() {
            return Err(damaged());
        }
        let target = crate::manifest::local_target()?;
        let pack = signed.pack_for(target)?;
        let archive = File::open(source.join(pack.filename()?))?;
        let metadata = archive.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_PACK {
            return Err(damaged());
        }
        let mut digest = Sha256::new();
        let size = io::copy(&mut archive.take(MAX_PACK + 1), &mut digest)?;
        if size > MAX_PACK || pack.sha256 != format!("{:x}", digest.finalize()) {
            return Err(damaged());
        }
        Ok(signed)
    })();
    checked.map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "This copy of Kuvo is damaged. Download it again, then try again.",
        )
    })
}

/// Probe the new programs in a private folder and leave the selected release in place.
pub(crate) fn prepare(
    home: &Home,
    signed: &SignedRelease,
    target: &str,
    bytes: &[u8],
    envelope: &[u8],
    keys: &[String],
    step: impl Fn(crate::update_status::Step),
) -> io::Result<ReleaseRef> {
    prepare_pack(
        home,
        signed,
        target,
        Cursor::new(bytes),
        envelope,
        StageFor::Fleet(keys),
        step,
    )
}

/// The autonomous updater keeps the compressed archive on disk. The same
/// signed file-list verification and publication serve offline media and peers.
pub(crate) fn prepare_file(
    home: &Home,
    signed: &SignedRelease,
    target: &str,
    file: File,
    envelope: &[u8],
    step: impl Fn(crate::update_status::Step),
) -> io::Result<ReleaseRef> {
    let keys = crate::fleet::trusted_keys(home);
    prepare_pack(home, signed, target, file, envelope, StageFor::Fleet(&keys), step)
}

pub(crate) fn verify_pack(reader: &mut (impl Read + Seek), expected: &str) -> io::Result<()> {
    reader.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    let size = io::copy(&mut (&mut *reader).take(MAX_PACK + 1), &mut digest)?;
    if size > MAX_PACK || format!("{:x}", digest.finalize()) != expected {
        return Err(damaged());
    }
    reader.seek(SeekFrom::Start(0))?;
    Ok(())
}

/// Derive file digests from the signed archive itself, not the mutable
/// installation receipt. Only a release whose archive is still retained may
/// supply an executable to the independently running rescue job.
pub(crate) fn signed_file_list(
    home: &Home,
    release: &Release,
    keys: &[String],
) -> io::Result<Option<BTreeMap<String, String>>> {
    let folder = release.folder(home.root());
    if !folder.join(SIGNED).is_file() || !folder.join("pack").is_file() {
        return Ok(None);
    }
    let envelope = read_release(&folder.join(SIGNED), MAX_ENVELOPE)?;
    let signed = SignedRelease::verify(&envelope, keys)?;
    let pack = signed.pack_for(crate::manifest::local_target()?)?;
    let reference = signed.reference(pack);
    if reference.target()? != *release {
        return Err(damaged());
    }
    let mut file = File::open(folder.join("pack"))?;
    verify_pack(&mut file, &reference.sha256)?;
    let mut archive = tar::Archive::new(GzDecoder::new(file).take(MAX_EXPANDED));
    let mut found = None;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path_bytes();
        if path.as_ref() != b"box.json" && path.as_ref() != b"./box.json" {
            continue;
        }
        if found.is_some() || !entry.header().entry_type().is_file() || entry.size() > 10_000_000 {
            return Err(damaged());
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes)?;
        let contents = contents(&bytes)?;
        if contents.kuvo != "box/1"
            || contents.launch != "rust"
            || contents.version != reference.version
        {
            return Err(damaged());
        }
        found = Some(names(&contents)?);
    }
    found.map(Some).ok_or_else(damaged)
}

enum StageFor<'a> {
    Fleet(&'a [String]),
    Install,
    /// An install whose media this installer made in place from this very release, on a computer
    /// with nothing of an earlier Kuvo's: taken as made (`select_install`).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Made,
}

fn prepare_pack(
    home: &Home,
    signed: &SignedRelease,
    target: &str,
    mut archive: impl Read + Seek,
    envelope: &[u8],
    purpose: StageFor<'_>,
    step: impl Fn(crate::update_status::Step),
) -> io::Result<ReleaseRef> {
    // Every release prepared here, from the feed, media or by hand: never a box/2 release before
    // this computer runs the version it requires (an installer's own fresh folder always takes it,
    // and so does media it made in place from this release once it was found fresh).
    match purpose {
        StageFor::Fleet(keys) => crate::stone::admit(home, signed, keys)?,
        StageFor::Install => crate::stone::admit(home, signed, &crate::fleet::trusted_keys(home))?,
        StageFor::Made => {}
    }
    let _awake = (matches!(purpose, StageFor::Fleet(_)) && kuvo_os::rental::rented(home.root()))
        .then(|| kuvo_store::rental::prepare(home.root()))
        .transpose()?;
    let pack = signed.pack_for(target)?;
    verify_pack(&mut archive, &pack.sha256)?;
    let reference = signed.reference(pack);
    let release = reference.target()?;
    let versions = home.root().join("versions");
    files::create_private_dirs(&versions)?;
    files::create_private_dirs(&home.run())?;
    // Serialize stage publication and its ready fact. Download and signature admission
    // are outside the lock and the running release never waits on it.
    let lock = match crate::lease::Lease::take(home, crate::lease::STAGING) {
        Err(error)
            if error.kind() == io::ErrorKind::WouldBlock
                && matches!(purpose, StageFor::Fleet(_))
                && signed
                    .switch_at()
                    .is_some_and(|at| at <= crate::updater::clock_now(home))
                && crate::rescue::allowed(home) =>
        {
            crate::lease::recover(home, crate::lease::STAGING, true)?;
            crate::lease::Lease::take(home, crate::lease::STAGING)?
        }
        result => result?,
    };
    for entry in fs::read_dir(&versions)? {
        lock.pulse()?;
        let entry = entry?;
        let name = entry.file_name();
        if name
            .to_str()
            .is_some_and(|name| name.starts_with(".staging-") || name.starts_with(".probe-"))
            && entry.file_type()?.is_dir()
        {
            files::remove_tree_synced(&entry.path())?;
        }
    }
    let draft = tempfile::Builder::new()
        .prefix(".staging-")
        .tempdir_in(&versions)?;
    let (contents, actual) =
        unpack_checked(draft.path(), signed, &reference, &mut archive, Some(&lock))?;
    if matches!(purpose, StageFor::Install | StageFor::Made) && !actual.contains_key("bin/kuvo-start") {
        return Err(io::Error::other("The selected release has no keeper."));
    }
    let binary = format!("bin/kuvo-box{}", std::env::consts::EXE_SUFFIX);
    step(crate::update_status::Step::CheckingIt);
    probe_program(
        &draft.path().join(&binary),
        &["selftest"],
        Some(home.root()),
        "The new box doesn't run here.",
        Duration::from_secs(10),
    )?;
    let bin = draft.path().join("bin");
    let plugins = draft.path().join("config/opencode/plugins");
    if plugins.exists() {
        fs::rename(plugins, bin.join("opencode-plugins"))?;
        fs::remove_dir_all(draft.path().join("config"))?;
    } else {
        files::create_private_dirs(&bin.join("opencode-plugins"))?;
    }
    if !bin.join(".kuvo-boot").exists() {
        files::write_secret(&bin.join(".kuvo-boot"), format!("{release}\n").as_bytes())?;
    }
    keep_bridge_place(&bin)?;
    let receipt = json!({
        "formatVersion": 1,
        "version": reference.version,
        "sha256": reference.sha256,
        "engine": contents.engine,
        "files": contents.files,
        "engines": contents.engines,
        "downgradeSafe": contents.downgrade_safe,
    });
    let receipt = serde_json::to_vec(&receipt)?;
    files::write_secret(&bin.join(".installed.json"), &receipt)?;
    lock.pulse()?;
    publish(home, draft.path(), &release, &receipt, &actual)?;
    lock.pulse()?;
    let folder = release.folder(home.root());
    archive.seek(SeekFrom::Start(0))?;
    files::write_generated(&folder.join("pack"), |file| {
        io::copy(&mut archive, file)?;
        Ok(())
    })?;
    lock.pulse()?;
    keep_signed(&folder, envelope)?;
    if matches!(purpose, StageFor::Fleet(_)) {
        files::write_secret(
            &home.run().join("fleet-ready.json"),
            &serde_json::to_vec(&reference)?,
        )?;
        if let Err(error) = crate::retirement::sweep(home, &release) {
            eprintln!("Sweeping superseded Kuvo releases: {error}");
        }
    }
    Ok(reference)
}

fn unpack_checked(
    folder: &Path,
    signed: &SignedRelease,
    reference: &ReleaseRef,
    archive: impl Read,
    lease: Option<&crate::lease::Lease>,
) -> io::Result<(Contents, BTreeMap<String, String>)> {
    let actual = unpack(folder, archive, lease)?;
    let manifest_path = folder.join("box.json");
    let manifest = read_release(&manifest_path, 10_000_000)?;
    let contents = contents(&manifest)?;
    if contents.kuvo != "box/1"
        || contents.launch != "rust"
        || contents.version != reference.version
        || (!contents.engine.is_empty() && contents.engine != signed.engine())
    {
        return Err(damaged());
    }
    let expected = names(&contents)?;
    if expected != actual {
        return Err(damaged());
    }
    if !has_programs(&actual)
        || fs::read_to_string(folder.join("bin/box-version"))
            .map_err(|_| damaged())?
            .trim()
            != reference.version
    {
        return Err(damaged());
    }
    Ok((contents, actual))
}

/// The released-app move consumes a sealed release tree
/// beneath the installer's folder. The separate install lock outlives the move.
#[cfg(target_os = "macos")]
pub fn prepare_install(home: &Home, signed: &SignedRelease, source: &Path) -> io::Result<Home> {
    let target = crate::manifest::local_target()?;
    let pack = signed.pack_for(target)?;
    let bytes = read_release(&source.join(pack.filename()?), MAX_PACK)?;
    if sha256(&bytes) != pack.sha256 {
        return Err(damaged());
    }
    let reference = signed.reference(pack);
    let install = home.updates().join("install");
    files::create_private_dirs(&install)?;
    let published = Home::new(install.join(&pack.sha256))?;
    // The move checks its recorded inputs again before resuming. Never displace
    // a tree that a cut-short move may still be using.
    if published.root().join("release/box.json").is_file() {
        return Ok(published);
    }
    let draft = tempfile::Builder::new()
        .prefix(".media-")
        .tempdir_in(&install)?;
    let media = Home::new(draft.path().to_owned())?;
    let release = media.root().join("release");
    files::create_private_dirs(&release)?;
    unpack_checked(&release, signed, &reference, bytes.as_slice(), None)?;
    probe_program(
        &release.join("bin/kuvo-box"),
        &["selftest"],
        None,
        "The new box doesn't run here.",
        Duration::from_secs(10),
    )?;
    // Fresh installations have no coding-agent program yet.
    files::create_private_dirs(&media.root().join("engine"))?;
    files::sync_tree(draft.path(), home.root())?;
    files::replace_synced(draft.path(), published.root())?;
    Ok(published)
}

/// Select the verified release that a Mac move or fresh making just installed.
/// Run before starting the Helper, while the installer still owns its lock.
#[cfg(target_os = "macos")]
pub fn select_install(
    home: &Home,
    signed: &SignedRelease,
    source: &Path,
    envelope: &[u8],
) -> io::Result<()> {
    let target = crate::manifest::local_target()?;
    let pack = signed.pack_for(target)?;
    let reference = signed.reference(pack);
    let selection = reference.target()?;
    let selected = home.bin();
    let entry = fs::symlink_metadata(&selected)?;
    if entry.file_type().is_symlink()
        && fs::read_link(&selected)? == Path::new(&selection.to_string())
    {
        return selection.validate(home.root());
    }
    let changed = || io::Error::other("The selected installation changed while it was made.");
    if !entry.is_dir() {
        return Err(changed());
    }
    let installed = read_release(&home.root().join("box.json"), 10_000_000)?;
    let current = contents(&installed)?;
    if current.launch != "rust"
        || current.version != reference.version
        || (!current.engine.is_empty() && current.engine != signed.engine())
    {
        return Err(changed());
    }
    // A release past 0.8.0 is taken here only as this installer made it in place: from this very
    // pack (`prepare_install`, which a box/2 release reaches only on a Mac with nothing of an earlier
    // Kuvo's, kuvo-box install_media), its record the one in `bin`'s place. Anything else in a plain
    // `bin` goes through 0.8.0 first (crate::stone).
    let made = signed.requires().is_some()
        && read_release(
            &home.updates().join("install").join(&pack.sha256).join("release/box.json"),
            10_000_000,
        )
        .is_ok_and(|made| made == installed);
    let purpose = if made { StageFor::Made } else { StageFor::Install };
    prepare_install_selection_for(home, signed, source, envelope, purpose)?;
    if installed != read_release(&selection.folder(home.root()).join("box.json"), 10_000_000)? {
        return Err(changed());
    }

    select_initial(home, &selection)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
pub fn prepare_install_selection(
    home: &Home,
    signed: &SignedRelease,
    source: &Path,
    envelope: &[u8],
) -> io::Result<Release> {
    prepare_install_selection_for(home, signed, source, envelope, StageFor::Install)
}

#[cfg(any(target_os = "macos", target_os = "linux", windows))]
fn prepare_install_selection_for(
    home: &Home,
    signed: &SignedRelease,
    source: &Path,
    envelope: &[u8],
    purpose: StageFor<'_>,
) -> io::Result<Release> {
    let target = crate::manifest::local_target()?;
    let pack = signed.pack_for(target)?;
    let bytes = read_release(&source.join(pack.filename()?), MAX_PACK)?;
    prepare_pack(home, signed, target, Cursor::new(bytes), envelope, purpose, |_| {})?.target()
}

/// Select the staged release before the installed keeper starts. On Windows a running program
/// can't be replaced, so `bin` holds the stable programs Task Scheduler starts (the starter, and
/// the keeper it runs), copied from the release, and the plain selector file names the release.
#[cfg(windows)]
pub fn select_initial(home: &Home, selection: &Release) -> io::Result<()> {
    selection.validate(home.root())?;
    files::create_private_dirs(&home.bin())?;
    crate::windows::stage_local_release(home.root(), &selection.executable(home.root()))?;
    selection.write(&home.root().join(crate::SELECTOR))
}

/// Select the staged release before the installed keeper starts.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub fn select_initial(home: &Home, selection: &Release) -> io::Result<()> {
    selection.validate(home.root())?;
    let keeper = crate::shell_keeper(&selection.folder(home.root()).join("bin"));
    if !fs::symlink_metadata(keeper).is_ok_and(|entry| entry.is_file()) {
        return Err(io::Error::other("The selected release has no keeper."));
    }
    let selected = home.bin();
    let target = selection.to_string();
    match fs::symlink_metadata(&selected) {
        Ok(entry)
            if entry.file_type().is_symlink()
                && fs::read_link(&selected)? == Path::new(&target) =>
        {
            return Ok(());
        }
        Ok(entry) if entry.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::other(
                "The selected installation changed while it was made.",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            std::os::unix::fs::symlink(target, &selected)?;
            return files::sync_parent(&selected);
        }
        Err(error) => return Err(error),
    }
    let install = home.updates().join("install");
    files::create_private_dirs(&install)?;
    let draft = tempfile::Builder::new()
        .prefix(".selection-")
        .tempdir_in(install)?;
    let next = draft.path().join("bin");
    std::os::unix::fs::symlink(target, &next)?;
    files::exchange_entries(&next, &selected)?;
    files::remove_tree_synced(&next)
}

/// A home's first release from the programs in its own `bin` (on Windows, where Task Scheduler
/// starts them and a running program can't be replaced): selected, and named by the release they
/// came from. Its record (`box.json`, beside `bin` as in a pack) must name the box's own bytes, so
/// the version is the release's, never this build's.
pub fn select_first_release(home: &Path, runtime: &[&str]) -> io::Result<()> {
    let keys = crate::fleet::trusted_keys(&Home::new(home.to_owned())?);
    select_first_release_with(home, runtime, &keys)
}

/// [`select_first_release`], its signed record checked with `keys`.
pub(crate) fn select_first_release_with(home: &Path, runtime: &[&str], keys: &[String]) -> io::Result<()> {
    let run = home.join("run");
    files::create_private_dirs(&run)?;
    let selection_home = Home::new(home.to_owned())?;
    let _lock = crate::lease::Lease::take(&selection_home, crate::lease::SELECTION)?;
    let selector = home.join(SELECTOR);
    if Release::read(&selector)?.is_some() {
        return Ok(());
    }
    let program = format!("kuvo-box{}", std::env::consts::EXE_SUFFIX);
    let stable = home.join("bin");
    let digest = {
        let mut digest = Sha256::new();
        io::copy(&mut File::open(stable.join(&program))?, &mut digest)?;
        format!("{:x}", digest.finalize())
    };
    let missing = || {
        io::Error::new(
            io::ErrorKind::NotFound,
            "This copy of Kuvo is missing its release record (box.json beside its bin folder). Download it again, then try again.",
        )
    };
    let record = read_release(&home.join("box.json"), 10_000_000).map_err(|_| missing())?;
    let contents = contents(&record).map_err(|_| missing())?;
    if contents.kuvo != "box/1"
        || contents.launch != "rust"
        || contents.files.get(&format!("bin/{program}")) != Some(&digest)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "This copy of Kuvo's release record doesn't name its program. Download it again, then try again.",
        ));
    }
    // Its signed record, where the package carries this release's beside `bin`: it says which pack
    // this computer runs, and the release is then named by that pack, as a staged one is (one
    // identity, which 0.8.0's step reads: crate::stone). One that can't be read, or is another
    // release's, is left: nothing is said rather than something wrong.
    let signed = home.join(SIGNED);
    let kept = if signed.try_exists()? {
        match read_release(&signed, MAX_ENVELOPE) {
            Ok(envelope)
                if crate::manifest::claimed_version(&envelope).as_deref()
                    == Some(contents.version.as_str()) =>
            {
                Some(envelope)
            }
            Ok(_) => {
                eprintln!("The signed record beside bin is another release's; it isn't kept.");
                None
            }
            Err(error) => {
                eprintln!("The signed record beside bin can't be read ({error}); it isn't kept.");
                None
            }
        }
    } else {
        None
    };
    let pack = kept.as_deref().and_then(|envelope| {
        let signed = SignedRelease::verify(envelope, keys).ok()?;
        let pack = signed.pack_for(crate::manifest::local_target().ok()?).ok()?;
        (signed.launches_rust() && signed.version() == contents.version)
            .then(|| signed.reference(pack).target().ok())
            .flatten()
    });
    let release: Release = match pack {
        Some(release) => release,
        None => format!("versions/{}-{}/bin", contents.version, &digest[..12]).parse()?,
    };
    let folder = release.folder(home);
    let bin = folder.join("bin");
    files::create_private_dirs(&bin)?;
    for name in std::iter::once(program.as_str()).chain(runtime.iter().copied()) {
        let source = stable.join(name);
        if name == program || source.try_exists()? {
            files::write_generated(&bin.join(name), |writer| {
                io::copy(&mut File::open(&source)?, writer).map(drop)
            })?;
        }
    }
    files::write_secret(&folder.join("box.json"), &record)?;
    // (Kept as a staged release keeps its.)
    if let Some(envelope) = &kept {
        keep_signed(&folder, envelope)?;
    }
    release.validate(home)?;
    release.write(&selector)
}

/// Keeps a release's signed record in its folder.
fn keep_signed(folder: &Path, envelope: &[u8]) -> io::Result<()> {
    files::write_secret(&folder.join(SIGNED), envelope)
}

fn probe_program(
    program: &Path,
    args: &[&str],
    cwd: Option<&Path>,
    failure: &str,
    timeout: Duration,
) -> io::Result<()> {
    // These commands report an exit status and can finish before the keeper can
    // read a process start identity. The installer itself owns and reaps them.
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .spawn()
        .map_err(|error| io::Error::other(format!("{failure} {error}")))?;
    let until = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => return Ok(()),
            Ok(Some(_)) => return Err(io::Error::other(failure)),
            Ok(None) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            result => {
                if child.kill().is_ok() {
                    let _ = child.wait();
                }
                return result.and(Err(io::Error::new(io::ErrorKind::TimedOut, failure)));
            }
        }
    }
}

fn publish(
    home: &Home,
    draft: &Path,
    release: &Release,
    receipt: &[u8],
    hashes: &BTreeMap<String, String>,
) -> io::Result<()> {
    let folder = release.folder(home.root());
    if folder.try_exists()? {
        // A retry after the durable rename may have lost only the ready fact.
        // A different full digest with the same filename prefix must never replace it.
        if fs::read(folder.join("bin/.installed.json"))? != receipt {
            return Err(io::Error::other(
                "A different release is already staged at this location.",
            ));
        }
        if fs::read(folder.join("box.json"))? != fs::read(draft.join("box.json"))? {
            return Err(damaged());
        }
        for (name, hash) in hashes {
            let file = match name.strip_prefix("config/opencode/plugins/") {
                Some(plugin) => folder.join("bin/opencode-plugins").join(plugin),
                None => folder.join(name),
            };
            if !fs::symlink_metadata(&file)?.is_file() {
                return Err(damaged());
            }
            let mut digest = Sha256::new();
            io::copy(&mut File::open(file)?, &mut digest)?;
            if format!("{:x}", digest.finalize()) != *hash {
                return Err(damaged());
            }
        }
    } else {
        files::sync_tree(draft, home.root())?;
        files::replace_synced(draft, &folder)?;
    }
    release.validate(home.root())
}

fn contents(bytes: &[u8]) -> io::Result<Contents> {
    let record = ObjectFormat::additive("Box pack file list")
        .decode(serde_json::from_slice(bytes)?)
        .map_err(io::Error::other)?;
    serde_json::from_value(serde_json::Value::Object(record.fields)).map_err(io::Error::other)
}

/// The programs this computer runs from a release: the box, and on native
/// Windows its runtime library and the starter Task Scheduler launches.
const PROGRAMS: &[&str] = if cfg!(windows) {
    &[
        "bin/kuvo-box.exe",
        "bin/libunwind.dll",
        "bin/kuvo-starter.exe",
    ]
} else {
    &["bin/kuvo-box"]
};

fn has_programs(files: &BTreeMap<String, String>) -> bool {
    PROGRAMS.iter().all(|name| files.contains_key(*name))
}

fn names(contents: &Contents) -> io::Result<BTreeMap<String, String>> {
    let mut expected = contents.files.clone();
    if expected.keys().any(|name| !ordinary_file(name)) {
        return Err(outside());
    }
    for (bundle, members) in &contents.bundles {
        let app = bundle.strip_prefix("bin/").ok_or_else(outside)?;
        if !app.ends_with(".app")
            || !app.starts_with(|c: char| c.is_ascii_alphanumeric())
            || !app
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._ -".contains(&b))
        {
            return Err(outside());
        }
        for (name, digest) in members {
            if !name.split('/').all(bundle_part) {
                return Err(outside());
            }
            expected.insert(format!("{bundle}/{name}"), digest.clone());
        }
    }
    Ok(expected)
}

fn ordinary_file(path: &str) -> bool {
    let name = ["bin/runtime/", "bin/", "config/opencode/plugins/"]
        .iter()
        .find_map(|prefix| path.strip_prefix(prefix));
    name.is_some_and(|name| {
        !matches!(name, "" | "." | ".." | ".installed.json")
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    })
}

fn bundle_part(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+ -".contains(&b))
}

fn unpack(
    folder: &Path,
    source: impl Read,
    lease: Option<&crate::lease::Lease>,
) -> io::Result<BTreeMap<String, String>> {
    let mut archive = tar::Archive::new(GzDecoder::new(source).take(MAX_EXPANDED));
    let mut hashes = BTreeMap::new();
    for entry in archive.entries()? {
        if let Some(lease) = lease {
            lease.pulse()?;
        }
        let mut entry = entry?;
        let raw = entry.path_bytes().into_owned();
        let raw = std::str::from_utf8(&raw).map_err(|_| outside())?;
        let name = raw.strip_prefix("./").unwrap_or(raw).trim_end_matches('/');
        let kind = entry.header().entry_type();
        if name.is_empty() || name == "." {
            if kind.is_dir() {
                continue;
            }
            return Err(outside());
        }
        if !name.split('/').all(safe_component) {
            return Err(outside());
        }
        // Directory entries are implicit and no permissions come from them.
        if kind.is_dir() {
            continue;
        }
        if !kind.is_file() {
            return Err(outside());
        }
        let path = folder.join(name);
        let parent = path.parent().ok_or_else(outside)?;
        files::create_private_dirs(parent)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let mut digest = Sha256::new();
        let size = io::copy(&mut entry, &mut DigestFile(&mut file, &mut digest, lease))?;
        if size != entry.size() {
            return Err(damaged());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = 0o600 | (entry.header().mode()? & 0o111);
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        if name != "box.json" {
            hashes.insert(name.to_string(), format!("{:x}", digest.finalize()));
        }
    }
    Ok(hashes)
}

/// The named files of a verified pack, in the order asked; `None` for one it doesn't have.
pub fn pack_files(bytes: &[u8], names: &[&str]) -> io::Result<Vec<Option<Vec<u8>>>> {
    let mut found = vec![None; names.len()];
    let mut archive = tar::Archive::new(GzDecoder::new(bytes).take(MAX_EXPANDED));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw = entry.path_bytes().into_owned();
        let name = String::from_utf8_lossy(&raw);
        let name = name.strip_prefix("./").unwrap_or(&name);
        let Some(slot) = names.iter().position(|wanted| *wanted == name) else {
            continue;
        };
        if !entry.header().entry_type().is_file() {
            return Err(damaged());
        }
        let mut file = Vec::new();
        entry.read_to_end(&mut file)?;
        found[slot] = Some(file);
    }
    Ok(found)
}

/// Takes programs out of a verified pack into `folder`, each by its name in the pack and the one it
/// gets there; all of them have to be in it. Streamed, as a program is large.
pub fn take_out(pack: impl Read, programs: &[(&str, &str)], folder: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(GzDecoder::new(pack).take(MAX_EXPANDED));
    let mut left: Vec<_> = programs.to_vec();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let raw = entry.path_bytes().into_owned();
        let name = String::from_utf8_lossy(&raw);
        let name = name.strip_prefix("./").unwrap_or(&name);
        let Some(found) = left.iter().position(|(wanted, _)| *wanted == name) else {
            continue;
        };
        if !entry.header().entry_type().is_file() {
            return Err(damaged());
        }
        let (_, to) = left.swap_remove(found);
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o755);
        if io::copy(&mut entry, &mut options.open(folder.join(to))?)? != entry.size() {
            return Err(damaged());
        }
        if left.is_empty() {
            return Ok(());
        }
    }
    Err(damaged())
}

fn safe_component(part: &str) -> bool {
    // Use one spelling on every platform, including Windows' alternate streams
    // and device names, where an apparently relative path can escape the draft.
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix)
                .is_some_and(|suffix| suffix.len() == 1 && suffix.as_bytes()[0].is_ascii_digit())
        });
    !part.is_empty()
        && !part.ends_with(['.', ' '])
        && !device
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+ -".contains(&b))
}

struct DigestFile<'a>(
    &'a mut File,
    &'a mut Sha256,
    Option<&'a crate::lease::Lease>,
);

impl Write for DigestFile<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.0.write(bytes)?;
        self.1.update(&bytes[..written]);
        if let Some(lease) = self.2 {
            lease.pulse()?;
        }
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

fn damaged() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, DAMAGED)
}

fn outside() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "The release names a file outside Kuvo’s folder.",
    )
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use sha2::{Digest, Sha256};

    use super::select_first_release;
    use crate::fleet;
    use kuvo_store::home::Home;

    #[test]
    fn a_first_release_from_a_package_is_named_by_its_release_and_isnt_updated_to_itself() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let program = format!("kuvo-box{}", std::env::consts::EXE_SUFFIX);
        // As `install --startup` stages a package: its programs in bin, its record beside bin.
        fs::create_dir_all(home.join("bin")).unwrap();
        let bytes = b"the release's own program".to_vec();
        fs::write(home.join("bin").join(&program), &bytes).unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let record = |files| json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "launch": "rust", "files": files});
        let other = format!("{:x}", Sha256::digest(b"another program"));
        fs::write(
            home.join("box.json"),
            record(json!({format!("bin/{program}"): other})).to_string(),
        )
        .unwrap();
        let refused = select_first_release(&home, &[]).unwrap_err();
        assert!(
            refused.to_string().contains("doesn't name its program"),
            "{refused}"
        );
        fs::remove_file(home.join("box.json")).unwrap();
        let missing = select_first_release(&home, &[]).unwrap_err();
        assert!(
            missing.to_string().contains("missing its release record"),
            "{missing}"
        );

        fs::write(
            home.join("box.json"),
            record(json!({format!("bin/{program}"): digest})).to_string(),
        )
        .unwrap();
        select_first_release(&home, &[]).unwrap();
        let home = Home::new(home).unwrap();
        let (version, selected) = fleet::installed(&home).unwrap();
        assert_eq!(version.as_deref(), Some("0.8.0"));
        assert_eq!(
            selected.unwrap().to_string(),
            format!("versions/0.8.0-{}/bin", &digest[..12])
        );
        // The main's release, the same one, is no update for it (as a candidate compares).
        let order = crate::prepare_command::version_order;
        assert!(order("0.8.0") <= version.as_deref().and_then(order));
    }

    /// A first release from a package that carries its signed record (`boxes.json` beside `bin`,
    /// as a native Windows PC is given one) keeps it with the release, as a staged one does: it's
    /// what says which pack the computer runs, so it counts as updated to that release (#5146).
    #[test]
    fn a_first_release_keeps_the_signed_record_it_came_with() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let program = format!("kuvo-box{}", std::env::consts::EXE_SUFFIX);
        fs::create_dir_all(home.join("bin")).unwrap();
        let bytes = b"the release's own program".to_vec();
        fs::write(home.join("bin").join(&program), &bytes).unwrap();
        let digest = format!("{:x}", Sha256::digest(&bytes));
        let record = json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "launch": "rust", "files": {format!("bin/{program}"): digest}});
        fs::write(home.join("box.json"), record.to_string()).unwrap();
        let envelope = |version: &str| {
            use base64::Engine as _;
            let manifest = base64::engine::general_purpose::STANDARD
                .encode(json!({"kuvo": "box/1", "version": version}).to_string());
            json!({"manifest": manifest, "signature": "", "key": ""}).to_string()
        };
        // Another release's, left from an earlier one: not kept.
        let scratch_other = tempfile::tempdir().unwrap();
        let other = scratch_other.path().join("home");
        fs::create_dir_all(other.join("bin")).unwrap();
        fs::write(other.join("bin").join(&program), &bytes).unwrap();
        fs::write(other.join("box.json"), record.to_string()).unwrap();
        fs::write(other.join(super::SIGNED), envelope("0.7.9")).unwrap();
        select_first_release(&other, &[]).unwrap();
        let other = Home::new(other).unwrap();
        let (_, selected) = fleet::installed(&other).unwrap();
        assert_eq!(fleet::installed_envelope(&other, &selected.unwrap()), None);
        // This release's: kept with it.
        let signed = envelope("0.8.0");
        fs::write(home.join(super::SIGNED), &signed).unwrap();
        select_first_release(&home, &[]).unwrap();
        let home = Home::new(home).unwrap();
        let (_, selected) = fleet::installed(&home).unwrap();
        assert_eq!(
            fleet::installed_envelope(&home, &selected.unwrap()),
            Some(signed)
        );
    }

    /// A Mac's installer makes its media in place, a plain `bin`, before selecting it. A release past
    /// 0.8.0 is selected from it only as this installer made it from that very release (on a Mac with
    /// nothing of an earlier Kuvo's); the same plain `bin` with nothing to show it was made here is an
    /// earlier Kuvo's as far as anyone knows, and goes through 0.8.0 first.
    #[cfg(target_os = "macos")]
    #[test]
    fn media_made_in_place_past_0_8_0_is_selected_only_as_its_installer_made_it() {
        use base64::{Engine as _, engine::general_purpose::STANDARD};
        use ed25519_dalek::{Signer as _, SigningKey};
        use kuvo_store::layout;

        let program = b"#!/bin/sh\nexit 0\n".as_slice();
        let files = [("bin/kuvo-box", program), ("bin/kuvo-start", program), ("bin/box-version", b"0.8.1\n".as_slice())];
        let record = json!({"kuvo": "box/1", "version": "0.8.1", "launch": "rust",
            "files": files.iter().map(|(name, bytes)| (*name, format!("{:x}", Sha256::digest(bytes)))).collect::<std::collections::BTreeMap<_, _>>()})
        .to_string();
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, bytes) in std::iter::once(("box.json", record.as_bytes())).chain(files) {
            let mut header = tar::Header::new_gnu();
            header.set_size(bytes.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            tar.append_data(&mut header, name, bytes).unwrap();
        }
        let pack = tar.into_inner().unwrap().finish().unwrap();
        let target = crate::manifest::local_target().unwrap();
        let descriptor = json!({"url": "https://example.invalid/box-0.8.1.tar.gz", "sha256": format!("{:x}", Sha256::digest(&pack))});
        let manifest = json!({"kuvo": "box/2", "requires": "0.8.0", "version": "0.8.1", "spreads": true, "launch": "rust",
            "switchAt": "2026-01-01T00:00:00Z", "pack": descriptor, "packs": {target: descriptor}})
        .to_string();
        let signer = SigningKey::from_bytes(&[7; 32]);
        let key = STANDARD.encode(signer.verifying_key().as_bytes());
        let envelope = json!({"key": key, "manifest": STANDARD.encode(&manifest),
            "signature": STANDARD.encode(signer.sign(&[b"kuvo-box v1\n", manifest.as_bytes()].concat()).to_bytes())})
        .to_string();
        let signed = crate::manifest::SignedRelease::verify(envelope.as_bytes(), &[key]).unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let source = scratch.path().join("app-box");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("box-0.8.1.tar.gz"), &pack).unwrap();
        // (As kuvo_move makes a home from the media: its release's `bin` and record in place.)
        let made = |home: &Home, media: &std::path::Path| {
            fs::create_dir_all(home.bin()).unwrap();
            for (name, _) in files {
                fs::copy(media.join(name), home.root().join(name)).unwrap();
            }
            fs::copy(media.join("box.json"), home.root().join("box.json")).unwrap();
            layout::publish(home).unwrap();
        };

        let home = Home::new(scratch.path().join("fresh")).unwrap();
        fs::create_dir_all(home.root()).unwrap();
        let media = super::prepare_install(&home, &signed, &source).unwrap();
        made(&home, &media.root().join("release"));
        super::select_install(&home, &signed, &source, envelope.as_bytes()).expect("made here from this release");
        let (version, selected) = fleet::installed(&home).unwrap();
        assert_eq!(version.as_deref(), Some("0.8.1"));
        assert_eq!(selected.unwrap().to_string(), signed.reference(signed.pack_for(target).unwrap()).target().unwrap().to_string());

        // The same plain `bin`, not made here.
        let home = Home::new(scratch.path().join("earlier")).unwrap();
        fs::create_dir_all(home.root()).unwrap();
        made(&home, &media.root().join("release"));
        let refused = super::select_install(&home, &signed, &source, envelope.as_bytes()).unwrap_err();
        assert!(crate::stone::is_behind(&refused), "{refused}");
    }

    /// One without it is still named by its release (an older package): nothing is made up.
    #[test]
    fn a_first_release_without_a_signed_record_keeps_none() {
        let scratch = tempfile::tempdir().unwrap();
        let home = scratch.path().join("home");
        let program = format!("kuvo-box{}", std::env::consts::EXE_SUFFIX);
        fs::create_dir_all(home.join("bin")).unwrap();
        fs::write(home.join("bin").join(&program), b"program").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"program"));
        let record = json!({"kuvo": "box/1", "version": "0.8.0", "engine": "2.2.6", "launch": "rust", "files": {format!("bin/{program}"): digest}});
        fs::write(home.join("box.json"), record.to_string()).unwrap();
        select_first_release(&home, &[]).unwrap();
        let home = Home::new(home).unwrap();
        let (_, selected) = fleet::installed(&home).unwrap();
        assert_eq!(fleet::installed_envelope(&home, &selected.unwrap()), None);
    }
}
