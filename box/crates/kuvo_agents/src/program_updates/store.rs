//! Side-by-side versioned staging for coding-agent programs.
//!
//! Each installed version is staged into `<home>/run/agents/programs/<program>/v_<key>/` so
//! running agent processes never execute from (or lock, on Windows) the user's installed binary.
//! Holders take a shared OS lock on `v_<key>.lease` for the life of the process (including across
//! resident restarts); once a newer version is active and the last lease drops, the old folder is
//! renamed aside and removed.
//!
//! An early version a person took is a copy here too, downloaded rather than staged from the
//! computer's program, which stays as it is. While it's recorded, it's the one in use: staging the
//! computer's program doesn't replace it, and no sweep takes it.

use std::{
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use kuvo_store::{files, locks::{self, FileLock}};
use sha2::{Digest, Sha256};

use super::{FileStamp, file_stamp, versions::npm_global_prefix};

const VERSION_PREFIX: &str = "v_";
const STAGING_PREFIX: &str = ".staging-";
const RETIRED_PREFIX: &str = ".retired-";
const LEASE_SUFFIX: &str = ".lease";
const LEASES_LOCK: &str = "leases.lock";
const INSTALL_LOCK: &str = "install.lock";
/// Names the version staged from the computer's own program.
const CURRENT_FILE: &str = "current";
/// Names the early version a person took: what Kuvo runs instead, until it's let go.
const EARLY_FILE: &str = "early";
/// An early version's folder. (An older Kuvo knows nothing of these and sweeps only `v_…`, so one
/// that ran for a while leaves it here.)
const EARLY_PREFIX: &str = "early_";
const READY_MARKER: &str = ".ready";
const FULL_HASH_LIMIT: u64 = 256 * 1024;
const EDGE_HASH_BYTES: usize = 4096;

pub fn program_root(home_root: &Path, program: &str) -> PathBuf {
    home_root.join("run/agents/programs").join(program)
}

/// A staged program ready to launch, holding a shared lease until the holder takes its own.
pub struct Staged {
    pub executable: PathBuf,
    pub version_dir: Option<PathBuf>,
    /// Only a copy whose source still matched after staging can share its version probe.
    pub(crate) source_key: Option<String>,
    _lease: Option<Lease>,
}

impl Staged {
    /// Trust a check of the install only for the exact version it would have
    /// staged then. A newer install may have failed to stage, or an npm
    /// launcher may be unchanged across two different packages.
    pub(crate) fn known_version(&self, source: &Path, cache: &Path) -> Option<String> {
        if let Some(version) = super::kept_installed_version(&self.executable, cache) {
            return Some(version);
        }
        let key = self.source_key.as_deref()?;
        let checked = super::kept_check(&super::check_file(cache, source), &file_stamp(source)?)?;
        checked.value.installed.filter(|_| checked.stage_key.as_deref() == Some(key))
    }
}

pub(super) fn codex_key(source: &Path) -> Option<String> {
    StagePlan::for_source(source, Some("@openai/codex")).ok()??.version_key().ok()
}

/// Shared OS file lock on a staged version. Dropping releases the lock and removes the version
/// immediately if it is no longer current and nothing else uses it.
pub struct Lease {
    program_dir: PathBuf,
    version_name: String,
    file: Option<FileLock>,
}

impl Lease {
    pub fn acquire_for_executable(executable: &Path) -> Option<Self> {
        let (program_dir, version_name) = staged_location(executable)?;
        if !program_dir.join(&version_name).join(READY_MARKER).is_file() {
            return None;
        }
        Self::acquire(&program_dir, &version_name).ok()
    }

    fn acquire(program_dir: &Path, version_name: &str) -> io::Result<Self> {
        let _leases = lock_exclusive(&program_dir.join(LEASES_LOCK))?;
        let file = locks::try_shared_file_lock(&lease_file(program_dir, version_name))?;
        Ok(Self {
            program_dir: program_dir.to_owned(),
            version_name: version_name.to_owned(),
            file: Some(file),
        })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        // (Let go first: a version still leased isn't retired.)
        drop(self.file.take());
        retire_if_unused(&self.program_dir, &self.version_name);
    }
}

/// Stage `source` into its immutable version directory and return a leased launch path. Keep
/// `Staged` alive until the holder has started and taken its own lease.
pub fn prepare(
    home_root: &Path,
    program: &str,
    source: &Path,
    npm_package: Option<&str>,
) -> io::Result<Staged> {
    let program_dir = program_root(home_root, program);
    if let Some(staged) = early_staged(&program_dir) {
        return Ok(staged);
    }
    prepare_own(home_root, program, source, npm_package, None, true)
}

/// `source` itself, staged and leased, whatever is in use. Where it can't be copied, the version
/// already serving goes on serving (`or_serving`), or that's an error.
fn prepare_own(
    home_root: &Path,
    program: &str,
    source: &Path,
    npm_package: Option<&str>,
    expected: Option<&FileStamp>,
    or_serving: bool,
) -> io::Result<Staged> {
    let validated = || expected.is_none_or(|stamp| file_stamp(source).as_ref() == Some(stamp));
    let changed = || io::Error::other("The program changed during its compatibility check.");
    if !validated() { return Err(changed()); }
    let Some(plan) = StagePlan::for_source(source, npm_package)? else {
        if expected.is_some() {
            return Err(io::Error::other("The program cannot be staged separately."));
        }
        return Ok(Staged {
            executable: source.to_owned(),
            version_dir: None,
            source_key: None,
            _lease: None,
        });
    };
    let program_dir = program_root(home_root, program);
    files::create_private_dirs(&program_dir)?;
    let key = plan.version_key()?;
    let version_dir = program_dir.join(&key);
    let staged_exe = version_dir.join(&plan.relative_entry);
    let lease = Lease::acquire(&program_dir, &key)?;
    if let Err(error) = stage(&program_dir, &version_dir, &plan.relative_entry, |dir| {
        plan.copy_into(dir)
    }) {
        drop(lease);
        return if or_serving { serving(&program_dir).ok_or(error) } else { Err(error) };
    }
    let (published, still_same) = {
        let _leases = lock_exclusive(&program_dir.join(LEASES_LOCK))?;
        let still_same = StagePlan::for_source(source, npm_package)
            .ok()
            .flatten()
            .and_then(|now| now.version_key().ok())
            .is_some_and(|now| now == key);
        if expected.is_some() && (!still_same || !validated()) { return Err(changed()); }
        let published = if still_same && read_key(&program_dir, CURRENT_FILE).as_deref() != Some(key.as_str()) {
            let written = files::write_atomic(&program_dir.join(CURRENT_FILE), key.as_bytes());
            if expected.is_some() { written?; }
            true
        } else {
            false
        };
        (published, still_same)
    };
    if published {
        sweep_program(&program_dir);
    }
    Ok(Staged {
        executable: staged_exe,
        version_dir: Some(version_dir),
        source_key: still_same.then_some(key),
        _lease: Some(lease),
    })
}

/// Puts the program (`entry` in it) into `version_dir` by `populate`, unless a complete copy is
/// there already.
fn stage(
    program_dir: &Path,
    version_dir: &Path,
    entry: &Path,
    populate: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let ready = || version_dir.join(READY_MARKER).is_file() && version_dir.join(entry).is_file();
    if ready() {
        return Ok(());
    }
    let _install = lock_exclusive(&program_dir.join(INSTALL_LOCK))?;
    if ready() {
        return Ok(());
    }
    let staging = tempfile::Builder::new()
        .prefix(STAGING_PREFIX)
        .tempdir_in(program_dir)?;
    populate(staging.path())?;
    if !staging.path().join(entry).is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("The copy has no {}.", entry.display()),
        ));
    }
    // (It names the program in it, for when a newer one can't be staged.)
    fs::write(
        staging.path().join(READY_MARKER),
        entry.as_os_str().as_encoded_bytes(),
    )?;
    if version_dir.exists()
        && let Ok(aside) = tempfile::Builder::new()
            .prefix(RETIRED_PREFIX)
            .tempdir_in(program_dir)
    {
        let aside = aside.keep();
        let _ = fs::rename(version_dir, aside.join("incomplete"));
        remove_tree(&aside);
    }
    let staging = staging.keep();
    retry_windows(|| fs::rename(&staging, version_dir))?;
    Ok(())
}

/// The version serving now, leased: one staged whole, whose marker names its program.
fn serving(program_dir: &Path) -> Option<Staged> {
    let key = read_current(program_dir)?;
    let version_dir = program_dir.join(&key);
    let executable = ready_program(program_dir, &key)?;
    let lease = Lease::acquire(program_dir, &key).ok()?;
    eprintln!(
        "Kuvo couldn't copy the newer program, and runs {} on.",
        executable.display()
    );
    Some(Staged {
        executable,
        version_dir: Some(version_dir),
        source_key: None,
        _lease: Some(lease),
    })
}

/// Stage the installed executable beside any running older versions and sweep unused ones.
pub fn stage_current(
    home_root: &Path,
    program: &str,
    source: &Path,
    npm_package: Option<&str>,
) -> io::Result<Option<PathBuf>> {
    let staged = prepare(home_root, program, source, npm_package)?;
    let dir = staged.version_dir.clone();
    drop(staged);
    sweep_program(&program_root(home_root, program));
    Ok(dir)
}

/// Lease the exact executable just checked for compatibility.
pub(crate) fn prepare_checked(
    home_root: &Path, program: &str, source: &Path, npm_package: Option<&str>, stamp: &FileStamp,
) -> io::Result<Staged> {
    prepare_own(home_root, program, source, npm_package, Some(stamp), false)
}

/// Publish only the exact executable just checked for compatibility. Unlike ordinary
/// staging of an already-supported program, failure must not quietly return an older copy.
pub(crate) fn stage_checked(
    home_root: &Path,
    program: &str,
    source: &Path,
    npm_package: Option<&str>,
    stamp: &FileStamp,
) -> io::Result<PathBuf> {
    let staged = prepare_own(home_root, program, source, npm_package, Some(stamp), false)?;
    let dir = staged.version_dir.clone().ok_or_else(|| io::Error::other("No staged program."))?;
    drop(staged);
    sweep_program(&program_root(home_root, program));
    Ok(dir)
}

/// Install or reuse a named immutable version directory (`v_<version>`) under
/// `<home>/run/agents/programs/<program>/`, holding a shared OS lease while the caller uses it.
/// `populate` runs under `install.lock` only when the version is missing or incomplete.
pub fn install_version(
    home_root: &Path,
    program: &str,
    version: &str,
    relative_entry: &Path,
    populate: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<Staged> {
    let key = if version.starts_with(VERSION_PREFIX) {
        version.to_owned()
    } else {
        format!("{VERSION_PREFIX}{version}")
    };
    let program_dir = program_root(home_root, program);
    files::create_private_dirs(&program_dir)?;
    let version_dir = program_dir.join(&key);
    let staged_exe = version_dir.join(relative_entry);
    let lease = Lease::acquire(&program_dir, &key)?;
    stage(&program_dir, &version_dir, relative_entry, populate)?;
    let published = {
        let _leases = lock_exclusive(&program_dir.join(LEASES_LOCK))?;
        if read_key(&program_dir, CURRENT_FILE).as_deref() != Some(key.as_str()) {
            let _ = files::write_atomic(&program_dir.join(CURRENT_FILE), key.as_bytes());
            true
        } else {
            false
        }
    };
    if published {
        sweep_program(&program_dir);
    }
    Ok(Staged {
        executable: staged_exe,
        version_dir: Some(version_dir),
        source_key: None,
        _lease: Some(lease),
    })
}

/// Whether the named version is already staged and ready on disk, without downloading or locking.
pub fn ready_version(
    home_root: &Path,
    program: &str,
    version: &str,
    relative_entry: &Path,
) -> Option<PathBuf> {
    let key = if version.starts_with(VERSION_PREFIX) {
        version.to_owned()
    } else {
        format!("{VERSION_PREFIX}{version}")
    };
    let dir = program_root(home_root, program).join(key);
    let exe = dir.join(relative_entry);
    (dir.join(READY_MARKER).is_file() && exe.is_file()).then_some(exe)
}

/// Whether an adopted holder's executable belongs to a version superseded by `current`.
pub fn is_outdated_executable(home_root: &Path, program: &str, executable: &Path) -> bool {
    let Some((dir, version_name)) = staged_location(executable) else {
        return false;
    };
    let expected = program_root(home_root, program);
    let same = dir == expected || fs::canonicalize(&dir).ok() == fs::canonicalize(&expected).ok();
    same && read_current(&expected).is_some_and(|current| current != version_name)
}

/// COMPAT(2027-03-11): Sweep unused versions, retired/aborted directories, orphaned leases, and legacy drain markers.
/// Goes when all supported peers, clients and rollback releases use the replacement.
pub fn sweep_all(home_root: &Path) {
    let agents = home_root.join("agents");
    let _ = fs::remove_dir_all(agents.join("program-draining"));
    let _ = fs::remove_dir_all(agents.join("program-installing"));
    let Ok(entries) = fs::read_dir(home_root.join("run/agents/programs")) else {
        return;
    };
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            sweep_program(&entry.path());
        }
    }
}

/// Kuvo's copies of `program` let go: none is current any more, and each no process uses goes
/// now (one still in use goes once it's let go, as an old version does). Staged again from the
/// computer's program the next time it runs.
pub fn forget_program(home_root: &Path, program: &str) {
    let program_dir = program_root(home_root, program);
    let _ = fs::remove_file(program_dir.join(EARLY_FILE));
    let _ = fs::remove_file(program_dir.join(CURRENT_FILE));
    sweep_program(&program_dir);
}

pub fn sweep_program(program_dir: &Path) {
    let Ok(entries) = fs::read_dir(program_dir) else {
        return;
    };
    let current = read_current(program_dir);
    let (mut to_delete, mut versions, mut leases, mut stagings) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(text) = name.to_str() else { continue };
        let path = entry.path();
        if text.starts_with(RETIRED_PREFIX) {
            to_delete.push(path);
        } else if text.starts_with(STAGING_PREFIX) {
            stagings.push(path);
        } else if let Some(version) = text.strip_suffix(LEASE_SUFFIX) {
            if names_version(version) && !program_dir.join(version).exists() {
                leases.push(version.to_owned());
            }
        } else if names_version(text)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
            && current.as_deref() != Some(text)
        {
            versions.push(text.to_owned());
        }
    }
    if !stagings.is_empty()
        && let Ok(_install) = locks::try_file_lock(&program_dir.join(INSTALL_LOCK))
    {
        to_delete.extend(stagings);
    }
    if (!versions.is_empty() || !leases.is_empty())
        && let Ok(_leases) = lock_exclusive(&program_dir.join(LEASES_LOCK))
    {
        let current = read_current(program_dir);
        for version in versions {
            if current.as_deref() != Some(version.as_str())
                && let Some(retired) = retire_version_locked(program_dir, &version)
            {
                to_delete.push(retired);
            }
        }
        for version in leases {
            let path = lease_file(program_dir, &version);
            if !program_dir.join(&version).exists()
                && let Ok(guard) = locks::try_file_lock(&path)
            {
                drop(guard);
                let _ = fs::remove_file(&path);
            }
        }
    }
    for path in to_delete {
        remove_tree(&path);
    }
}

fn retire_if_unused(program_dir: &Path, version_name: &str) {
    if read_current(program_dir).as_deref() == Some(version_name) {
        return;
    }
    let retired = {
        let Ok(_leases) = lock_exclusive(&program_dir.join(LEASES_LOCK)) else {
            return;
        };
        if read_current(program_dir).as_deref() == Some(version_name) {
            return;
        }
        retire_version_locked(program_dir, version_name)
    };
    if let Some(retired) = retired {
        remove_tree(&retired);
    }
}

/// OpenCode's server is its own holder: its verified process record protects
/// the staged binary across a resident crash or handover, until adoption
/// reacquires the normal in-process lease. Never remove on uncertain liveness.
fn opencode_record_holds(program_dir: &Path, version_dir: &Path) -> bool {
    if program_dir.file_name() != Some(OsStr::new("opencode")) { return false; }
    let Some(agents) = program_dir.parent().and_then(Path::parent) else { return false };
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Record {
        pid: u32,
        start_identity: String,
        native_executable: Option<PathBuf>,
    }
    ["opencode", "opencode-sign-ins", "opencode-probe", "opencode-migration-private", "opencode-migration-native"].iter().any(|folder| {
        let Some(record) = fs::read(agents.join(folder).join("server.json")).ok()
            .and_then(|bytes| serde_json::from_slice::<Record>(&bytes).ok()) else { return false; };
        record.native_executable.as_ref().is_some_and(|path| path.starts_with(version_dir))
            && kuvo_os::process::ProcessIdentity { pid: record.pid, start_identity: record.start_identity }.state()
                != kuvo_os::process::ProcessState::Stale
    })
}

fn retire_version_locked(program_dir: &Path, version_name: &str) -> Option<PathBuf> {
    let version_dir = program_dir.join(version_name);
    if !version_dir.is_dir() || opencode_record_holds(program_dir, &version_dir) {
        return None;
    }
    let lease_path = lease_file(program_dir, version_name);
    let guard = locks::try_file_lock(&lease_path).ok()?;
    let retired = tempfile::Builder::new()
        .prefix(RETIRED_PREFIX)
        .tempdir_in(program_dir)
        .ok()?
        .keep();
    if retry_windows(|| fs::rename(&version_dir, retired.join(version_name))).is_err() {
        let _ = fs::remove_dir(&retired);
        return None;
    }
    drop(guard);
    let _ = fs::remove_file(&lease_path);
    Some(retired)
}

fn lease_file(program_dir: &Path, version_name: &str) -> PathBuf {
    program_dir.join(format!("{version_name}{LEASE_SUFFIX}"))
}

/// The version in use: the early one a person took, else the one staged from the computer's program.
fn read_current(program_dir: &Path) -> Option<String> {
    early_key(program_dir).or_else(|| read_key(program_dir, CURRENT_FILE))
}

fn read_key(program_dir: &Path, file: &str) -> Option<String> {
    let text = fs::read_to_string(program_dir.join(file)).ok()?;
    let name = text.trim();
    let named = names_version(name) && Path::new(name).components().count() == 1;
    named.then(|| name.to_owned())
}

/// Whether `name` is a version's folder.
fn names_version(name: &str) -> bool {
    name.starts_with(VERSION_PREFIX) || name.starts_with(EARLY_PREFIX)
}

/// The program of a version that's here whole: its marker names it.
fn ready_program(program_dir: &Path, key: &str) -> Option<PathBuf> {
    let version_dir = program_dir.join(key);
    let entry = fs::read_to_string(version_dir.join(READY_MARKER)).ok()?;
    let executable = version_dir.join(entry.trim());
    (!entry.trim().is_empty() && executable.is_file()).then_some(executable)
}

/// The early version recorded, where its copy is here whole.
fn early_key(program_dir: &Path) -> Option<String> {
    read_key(program_dir, EARLY_FILE).filter(|key| ready_program(program_dir, key).is_some())
}

/// The early version in use, leased.
fn early_staged(program_dir: &Path) -> Option<Staged> {
    loop {
        let key = early_key(program_dir)?;
        let lease = Lease::acquire(program_dir, &key).ok()?;
        if let Some(executable) = ready_program(program_dir, &key) {
            return Some(Staged {
                executable,
                version_dir: Some(program_dir.join(&key)),
                source_key: None,
                _lease: Some(lease),
            });
        }
        // (Another was taken, or it was let go, before the lease was ours: the record says which.)
    }
}

/// The early version of `program` Kuvo uses here, and its executable.
pub fn early(home_root: &Path, program: &str) -> Option<(String, PathBuf)> {
    let program_dir = program_root(home_root, program);
    let key = early_key(&program_dir)?;
    let executable = ready_program(&program_dir, &key)?;
    Some((key.strip_prefix(EARLY_PREFIX)?.to_owned(), executable))
}

/// The early version whose program `executable` is, while it's the one in use.
pub(super) fn early_version_at(executable: &Path) -> Option<String> {
    let (program_dir, key) = staged_location(executable)?;
    (early_key(&program_dir)? == key).then(|| key.strip_prefix(EARLY_PREFIX).map(str::to_owned))?
}

/// Puts an early version here by `populate` and records it as the one in use. It replaces the one
/// before it, which goes once nothing runs it.
pub(super) fn take_early(
    home_root: &Path,
    program: &str,
    version: &str,
    entry: &Path,
    populate: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let key = format!("{EARLY_PREFIX}{version}");
    let program_dir = program_root(home_root, program);
    files::create_private_dirs(&program_dir)?;
    // (Held until it's recorded, so no sweep takes it first.)
    let lease = Lease::acquire(&program_dir, &key)?;
    let version_dir = program_dir.join(&key);
    stage(&program_dir, &version_dir, entry, populate)?;
    // (Unlike a staged copy, nothing on the computer could make it whole again.)
    files::sync_tree(&version_dir, &program_dir)?;
    {
        let _leases = lock_exclusive(&program_dir.join(LEASES_LOCK))?;
        files::write_atomic(&program_dir.join(EARLY_FILE), key.as_bytes())?;
    }
    drop(lease);
    sweep_program(&program_dir);
    Ok(())
}

/// Moves everything in `from` into `to`, both here in Kuvo's folder.
pub(super) fn move_into(from: &Path, to: &Path) -> io::Result<()> {
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        retry_windows(|| fs::rename(entry.path(), to.join(entry.file_name())))?;
    }
    Ok(())
}

/// Lets the early `version` go, if it's still the one in use: the computer's own program (`source`)
/// is again. That one is staged first, so there's always one to run: where it can't be, nothing
/// changes. The early copy goes once nothing runs it.
pub(super) fn leave_early(
    home_root: &Path,
    program: &str,
    version: &str,
    source: &Path,
    npm_package: Option<&str>,
) -> io::Result<()> {
    // (Leased until the record is gone.)
    let _own = prepare_own(home_root, program, source, npm_package, None, false)?;
    let program_dir = program_root(home_root, program);
    {
        let _leases = lock_exclusive(&program_dir.join(LEASES_LOCK))?;
        if read_key(&program_dir, EARLY_FILE).as_deref().and_then(|key| key.strip_prefix(EARLY_PREFIX)) != Some(version) {
            return Ok(());
        }
        fs::remove_file(program_dir.join(EARLY_FILE))?;
    }
    sweep_program(&program_dir);
    Ok(())
}

fn staged_location(executable: &Path) -> Option<(PathBuf, String)> {
    for ancestor in executable.ancestors().skip(1) {
        let name = ancestor.file_name()?.to_str()?;
        if names_version(name)
            && let Some(program_dir) = ancestor.parent()
            && program_dir.parent().and_then(Path::file_name) == Some(OsStr::new("programs"))
        {
            return Some((program_dir.to_owned(), name.to_owned()));
        }
    }
    None
}

fn lock_exclusive(path: &Path) -> io::Result<FileLock> {
    if let Some(parent) = path.parent() {
        files::create_private_dirs(parent)?;
    }
    locks::file_lock(path)
}

fn retry_windows(mut op: impl FnMut() -> io::Result<()>) -> io::Result<()> {
    let attempts = if cfg!(windows) { 10 } else { 1 };
    for attempt in 0..attempts {
        match op() {
            Ok(()) => return Ok(()),
            Err(error)
                if cfg!(windows)
                    && attempt + 1 < attempts
                    && (error.kind() == io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(5 | 32 | 33))) =>
            {
                std::thread::sleep(Duration::from_millis(30));
            }
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn remove_tree(path: &Path) {
    let _ = retry_windows(|| match fs::remove_dir_all(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    });
}

/// A release folder's manifest naming the program in it (`entrypoint`), as Codex's own installer
/// lays a release out: `bin/codex` beside the programs it runs (`codex-code-mode-host`,
/// `codex-exec-server`), its `codex-path` and `codex-resources`.
const RELEASE_MANIFEST: &str = "codex-package.json";
/// How far above its program a release folder's manifest is looked for.
const RELEASE_DEPTH: usize = 3;

struct StagePlan {
    relative_entry: PathBuf,
    files: Vec<(PathBuf, PathBuf)>,
    package: Option<Package>,
}

/// A folder the program needs whole, copied to `dest` in its version.
struct Package {
    source: PathBuf,
    dest: PathBuf,
    /// The file in it that says which version it is.
    manifest: &'static str,
}

/// The release folder `real` is the named program of, and where it is in it.
fn release_of(real: &Path) -> Option<(PathBuf, PathBuf)> {
    real.ancestors()
        .skip(1)
        .take(RELEASE_DEPTH)
        .find_map(|root| {
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(root.join(RELEASE_MANIFEST)).ok()?).ok()?;
            let entry = PathBuf::from(manifest["entrypoint"].as_str()?);
            let names_it = entry.is_relative()
                && fs::canonicalize(root.join(&entry)).is_ok_and(|named| named == real);
            names_it.then(|| (root.to_owned(), entry))
        })
}

/// The programs a Windows program runs from its own folder, named after it with no manifest to
/// say so (`codex-windows-sandbox-setup.exe` beside `codex.exe`, in a desktop app's copy).
fn helpers_beside(program: &Path) -> Vec<(PathBuf, PathBuf)> {
    let (Some(folder), Some(stem)) = (program.parent(), program.file_stem().and_then(OsStr::to_str)) else {
        return Vec::new();
    };
    if !program.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
        return Vec::new();
    }
    let named = format!("{}-", stem.to_ascii_lowercase());
    let mut helpers: Vec<_> = fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|each| {
            let name = each.file_name().to_string_lossy().to_ascii_lowercase();
            name.starts_with(&named) && name.ends_with(".exe") && each.path().is_file()
        })
        .map(|each| (each.path(), PathBuf::from(each.file_name())))
        .collect();
    helpers.sort();
    helpers
}

impl StagePlan {
    fn for_source(source: &Path, npm_package: Option<&str>) -> io::Result<Option<Self>> {
        let real = fs::canonicalize(source).unwrap_or_else(|_| source.to_owned());
        if inside_app_bundle(&real) {
            return Ok(None);
        }
        let file_name = source
            .file_name()
            .or_else(|| real.file_name())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Program has no name."))?
            .to_owned();
        if let Some(package) = npm_package
            && let Some(prefix) = npm_global_prefix(&real.to_string_lossy(), package)
        {
            let pkg_root = PathBuf::from(&prefix)
                .join("lib/node_modules")
                .join(package);
            if let Ok(rel_entry) = real.strip_prefix(&pkg_root)
                && pkg_root.is_dir()
            {
                let rel_pkg = PathBuf::from("node_modules").join(package);
                return Ok(Some(Self {
                    relative_entry: rel_pkg.join(rel_entry),
                    files: Vec::new(),
                    package: Some(Package {
                        source: pkg_root,
                        dest: rel_pkg,
                        manifest: "package.json",
                    }),
                }));
            }
        }
        if let Some((root, entry)) = release_of(&real) {
            return Ok(Some(Self {
                relative_entry: entry,
                files: Vec::new(),
                package: Some(Package {
                    source: root,
                    dest: PathBuf::new(),
                    manifest: RELEASE_MANIFEST,
                }),
            }));
        }
        let is_shim = real
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
        if is_shim && let Some(parent) = real.parent() {
            let mut copy_files = vec![(real.clone(), PathBuf::from(&file_name))];
            let package = npm_package.and_then(|pkg| {
                let dir = parent.join("node_modules").join(pkg);
                dir.is_dir().then(|| Package {
                    source: dir,
                    dest: PathBuf::from("node_modules").join(pkg),
                    manifest: "package.json",
                })
            });
            if package.is_none()
                && let Some(stem) = real.file_stem().and_then(OsStr::to_str)
            {
                for ext in ["cjs", "js", "mjs", "exe", "ps1"] {
                    let sibling = parent.join(format!("{stem}.{ext}"));
                    if sibling.is_file() {
                        copy_files.push((sibling, PathBuf::from(format!("{stem}.{ext}"))));
                    }
                }
            }
            return Ok(Some(Self {
                relative_entry: PathBuf::from(&file_name),
                files: copy_files,
                package,
            }));
        }
        let mut files = helpers_beside(&real);
        files.insert(0, (real, PathBuf::from(&file_name)));
        Ok(Some(Self {
            relative_entry: PathBuf::from(&file_name),
            files,
            package: None,
        }))
    }

    fn version_key(&self) -> io::Result<String> {
        let mut hasher = Sha256::new();
        hasher.update(self.relative_entry.as_os_str().as_encoded_bytes());
        hasher.update(b"\0");
        for (source, dest) in &self.files {
            hasher.update(dest.as_os_str().as_encoded_bytes());
            hasher.update(b"\0");
            hash_file(&mut hasher, source)?;
            if let Some(target) = super::opencode::windows_shim_target(source) {
                hash_file(&mut hasher, &target)?;
            }
        }
        if let Some(package) = &self.package {
            hasher.update(package.dest.as_os_str().as_encoded_bytes());
            hasher.update(b"\0");
            hash_file(&mut hasher, &package.source.join(package.manifest))?;
            if let Ok(rel) = self.relative_entry.strip_prefix(&package.dest)
                && package.source.join(rel).is_file()
            {
                hash_file(&mut hasher, &package.source.join(rel))?;
            }
        }
        Ok(format!(
            "{VERSION_PREFIX}{}",
            &hex::encode(hasher.finalize())[..16]
        ))
    }

    /// Copies everything the program needs into `staging_dir`, and checks the copy has it all.
    fn copy_into(&self, staging_dir: &Path) -> io::Result<()> {
        if let Some(package) = &self.package {
            let target = staging_dir.join(&package.dest);
            copy_dir_recursive(&package.source, &target)?;
            same_files(&package.source, &target)?;
        }
        for (source, rel_dest) in &self.files {
            let target = staging_dir.join(rel_dest);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(source, &target)?;
        }
        Ok(())
    }
}

/// Every file in `source` is in `copy`, the same size: an update replacing files as they were
/// copied leaves a copy that isn't the program.
fn same_files(source: &Path, copy: &Path) -> io::Result<()> {
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let (from, to) = (entry.path(), copy.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            same_files(&from, &to)?;
            continue;
        }
        let missing = if kind.is_symlink() {
            fs::symlink_metadata(&to).is_err()
        } else {
            fs::metadata(&to).map(|meta| meta.len()).ok() != Some(entry.metadata()?.len())
        };
        if missing {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("The copy of {} is incomplete.", from.display()),
            ));
        }
    }
    Ok(())
}

fn inside_app_bundle(path: &Path) -> bool {
    let mut saw_app = false;
    for component in path.components() {
        let text = component.as_os_str().to_string_lossy();
        if saw_app && text == "Contents" {
            return true;
        }
        saw_app = text.ends_with(".app");
    }
    false
}

fn hash_file(hasher: &mut Sha256, path: &Path) -> io::Result<()> {
    let meta = fs::metadata(path)?;
    hasher.update(path.as_os_str().as_encoded_bytes());
    hasher.update(b"\0");
    hasher.update(meta.len().to_le_bytes());
    if let Ok(modified) = meta.modified()
        && let Ok(since) = modified.duration_since(SystemTime::UNIX_EPOCH)
    {
        hasher.update(since.as_secs().to_le_bytes());
        hasher.update(since.subsec_nanos().to_le_bytes());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        hasher.update(meta.dev().to_le_bytes());
        hasher.update(meta.ino().to_le_bytes());
    }
    let mut file = File::open(path)?;
    if meta.len() <= FULL_HASH_LIMIT {
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.read_to_end(&mut bytes)?;
        hasher.update(&bytes);
    } else {
        let mut buf = [0u8; EDGE_HASH_BYTES];
        let n = file.read(&mut buf)?;
        hasher.update(&buf[..n]);
        if file.seek(SeekFrom::End(-(EDGE_HASH_BYTES as i64))).is_ok() {
            let n = file.read(&mut buf)?;
            hasher.update(&buf[..n]);
        }
    }
    Ok(())
}

fn copy_dir_recursive(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_dir_recursive(&source, &target)?;
        } else if kind.is_symlink() {
            #[cfg(unix)]
            {
                let link = fs::read_link(&source)?;
                std::os::unix::fs::symlink(&link, &target)?;
            }
            #[cfg(windows)]
            if source.is_dir() {
                copy_dir_recursive(&source, &target)?;
            } else {
                fs::copy(&source, &target)?;
            }
        } else {
            fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod opencode_lease_tests {
    use super::*;

    #[test]
    fn a_live_opencode_record_keeps_the_previous_program_across_resident_handover() {
        let home = tempfile::tempdir().unwrap();
        let root = program_root(home.path(), "opencode");
        let old = root.join("v_old");
        let new = root.join("v_new");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(&new).unwrap();
        fs::write(root.join(CURRENT_FILE), b"v_new").unwrap();
        let record = home.path().join("run/agents/opencode/server.json");
        let executable = old.join("opencode");
        fs::write(&executable, b"previous program").unwrap();
        let identity = kuvo_os::process::ProcessIdentity::read(std::process::id()).unwrap().unwrap();
        files::write_atomic(&record, &serde_json::to_vec(&serde_json::json!({
            "pid": identity.pid,
            "startIdentity": identity.start_identity,
            "nativeExecutable": executable
        })).unwrap()).unwrap();
        // A resident has gone away (no OS lease is held), but its server's
        // process is alive while maintenance publishes the next version.
        sweep_program(&root);
        assert!(old.is_dir());
        assert!(new.is_dir());
        // The PID alone no longer belongs to the recorded process.
        files::write_atomic(&record, &serde_json::to_vec(&serde_json::json!({
            "pid": identity.pid,
            "startIdentity": "different-start-identity",
            "nativeExecutable": executable
        })).unwrap()).unwrap();
        sweep_program(&root);
        assert!(!old.exists());
        assert!(new.is_dir());
    }
}
