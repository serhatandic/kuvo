//! A placement made for one trip. Its initial copy and later differences
//! have the same format. Only the source selects the session's directory.
mod git;
pub mod landing;
#[cfg(test)]
mod tests;
pub(super) mod transfer;
use super::{pack, pack::private, source};
use git::Git;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Finish {
    Deleted,
    Moved,
    Reconnected,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub digest: String,
    pub mode: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub git: Option<Trees>,
    pub files: BTreeMap<String, File>,
    /// Paths protected locally. Never infer deletion from their absence.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub left: BTreeSet<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trees {
    pub head: Option<String>,
    pub branch: Option<String>,
    pub index: String,
    pub work: String,
}

/// Git packs carry the commit history and the changed blobs only. Sending
/// trees for the index and working files would repeat every sibling name
/// on a one-line edit. Rebuild each tree from the changes and verify its ID.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Changes {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    from_head: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    setup: Option<git::Setup>,
    pub trees: Trees,
    pub index: BTreeMap<String, Option<File>>,
    pub work: BTreeMap<String, Option<File>>,
}

/// For an onward trip only. A third computer can reconstruct the
/// original comparison point from the differences, without a list of
/// everything in the first computer's folder.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Earlier {
    git: Option<Trees>,
    files: BTreeMap<String, Option<File>>,
}

impl Earlier {
    fn between(
        original: &Snapshot,
        now: &Snapshot,
        folder: &Path,
        cache: &Path,
    ) -> io::Result<Self> {
        let mut files = BTreeMap::new();
        let (old, current) = match (&original.git, &now.git) {
            (Some(a), Some(b)) => {
                let git = Git::scratch(folder, cache)?;
                (
                    if original.files.is_empty() {
                        git.tree(&a.work)?
                    } else {
                        original.files.clone()
                    },
                    git.tree(&b.work)?,
                )
            }
            (None, None) => (original.files.clone(), now.files.clone()),
            _ => return Err(damaged()),
        };
        for name in old.keys().chain(current.keys()) {
            if old.get(name) != current.get(name) {
                files.insert(name.clone(), old.get(name).cloned());
            }
        }
        Ok(Self {
            git: original.git.clone(),
            files,
        })
    }

    fn save(self, path: &Path, mut files: BTreeMap<String, File>) -> io::Result<()> {
        for (name, digest) in self.files {
            if !valid(&name) || self.git.is_none() && private(&name) {
                return Err(damaged());
            }
            if let Some(file) = digest {
                if self.git.is_some() {
                    git::check_oid(&file.digest)?;
                } else if !pack::valid_id(&file.digest) {
                    return Err(damaged());
                }
                files.insert(name, file);
            } else {
                files.remove(&name);
            }
        }
        let original = Snapshot {
            git: self.git,
            files,
            left: Default::default(),
        };
        kuvo_store::files::write_atomic(path, &serde_json::to_vec(&original)?)
    }
}

impl Trees {
    fn ids(&self) -> impl Iterator<Item = &str> {
        self.head
            .as_deref()
            .into_iter()
            .chain([self.index.as_str(), self.work.as_str()])
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Disk {
    pub windows: bool,
    pub case_sensitive: bool,
    pub git: bool,
    pub path_limit: Option<usize>,
}
impl Default for Disk {
    fn default() -> Self {
        Self {
            windows: cfg!(windows),
            case_sensitive: true,
            git: true,
            path_limit: None,
        }
    }
}

fn damaged() -> io::Error {
    io::Error::other("The project copy is incomplete or damaged.")
}
fn utf8(bytes: &[u8]) -> io::Result<&str> {
    std::str::from_utf8(bytes)
        .map_err(|_| io::Error::other("This project has a file name that isn’t valid UTF-8."))
}

pub(super) fn valid(path: &str) -> bool {
    pack::safe_path(path)
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

fn windows_name(s: &str) -> bool {
    let stem = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|n| {
            matches!(
                n,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    !device && !s.ends_with(['.', ' ']) && !s.chars().any(|c| c < ' ' || "<>:\"\\|?*".contains(c))
}

impl Disk {
    pub fn here(staging: &Path) -> io::Result<Self> {
        let probe = tempfile::Builder::new()
            .prefix("trip-")
            .tempdir_in(staging)?;
        kuvo_store::files::write_new(&probe.path().join("Case"), &[])?;
        let case_sensitive = !probe.path().join("case").try_exists()?;
        let git = !kuvo_services::git::safe::asks_to_install()
            && Git::at(staging).run(&["version"]).is_ok();
        Ok(Self {
            case_sensitive,
            git,
            path_limit: cfg!(windows).then(|| 259usize.saturating_sub(staging.as_os_str().len())),
            ..Self::default()
        })
    }

    pub fn check<'a>(&self, names: impl IntoIterator<Item = &'a str>) -> io::Result<()> {
        let mut seen = BTreeMap::new();
        for (i, path) in names.into_iter().enumerate() {
            if i >= pack::MAX_ENTRIES {
                return Err(pack::too_many());
            }
            if !valid(path) {
                return Err(damaged());
            }
            if self.windows && !path.split('/').all(windows_name) {
                return Err(io::Error::other(format!(
                    "Windows can’t keep the file {path}."
                )));
            }
            if self
                .path_limit
                .is_some_and(|n| path.encode_utf16().count() > n)
            {
                return Err(io::Error::other(
                    "This project has paths too long for the other computer.",
                ));
            }
            if !self.case_sensitive {
                for end in path.match_indices('/').map(|(i, _)| i).chain([path.len()]) {
                    let prefix = &path[..end];
                    let key = prefix.nfc().collect::<String>().to_lowercase();
                    if let Some(first) = seen.insert(key, prefix)
                        && first != prefix
                    {
                        return Err(io::Error::other(format!(
                            "This disk can’t keep both {first} and {prefix}. Their names differ only in capitals."
                        )));
                    }
                }
            }
        }
        Ok(())
    }
}

/// Revisions are local to a pass. Only a file observed in that same snapshot
/// may lend its digest. A replacement with the same size and time is a miss.
type Revisions = BTreeMap<String, kuvo_os::files::FileStamp>;

pub fn capture(folder: &Path, cache: &Path, disk: &Disk) -> io::Result<Snapshot> {
    capture_pass(folder, cache, disk, None, &mut Revisions::new())
}

fn capture_pass(
    folder: &Path, cache: &Path, disk: &Disk,
    prior: Option<(&Snapshot, &Revisions)>, current: &mut Revisions,
) -> io::Result<Snapshot> {
    let started = std::time::SystemTime::now();
    if !disk.git {
        return Err(io::Error::other(
            "The other computer needs Git to take this project.",
        ));
    }
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(damaged());
    }
    fs::create_dir_all(cache)?;
    let mut left = BTreeSet::new();
    if folder.join(".git").try_exists()? {
        let trees = git::capture(folder, cache, disk, &mut left, prior, current)?;
        current.retain(|_, stamp| stamp.predates_scan(started));
        return Ok(Snapshot {
            git: Some(trees),
            files: BTreeMap::new(),
            left,
        });
    }
    let mut files = BTreeMap::new();
    let mut dirs = vec![String::new()];
    let mut bytes = 0u64;
    while let Some(prefix) = dirs.pop() {
        for entry in fs::read_dir(folder.join(&prefix))? {
            let entry = entry?;
            let name = entry.file_name().into_string().map_err(|_| damaged())?;
            if private(&name) {
                left.insert(format!("{prefix}{name}"));
                continue;
            }
            if name.eq_ignore_ascii_case(".git") {
                continue;
            }
            let path = format!("{prefix}{name}");
            let kind = entry.file_type()?;
            if kind.is_dir() {
                if pack::skipped(&name) {
                    continue;
                }
                if entry.path().join(".git").try_exists()? {
                    left.insert(path);
                    continue;
                }
                dirs.push(format!("{path}/"));
                continue;
            }
            if !kind.is_file() {
                left.insert(path);
                continue;
            }
            if !valid(&path) || files.len() >= pack::MAX_ENTRIES {
                return Err(pack::too_many());
            }
            let meta = entry.metadata()?;
            bytes = bytes.checked_add(meta.len()).ok_or_else(pack::too_big)?;
            pack::check_file_size(&path, bytes)?;
            let mode = if cfg!(windows) {
                "unknown"
            } else if pack::executable(&entry.path()) {
                "100755"
            } else {
                "100644"
            };
            let stamp = kuvo_os::files::file_stamp(&entry.path())?;
            let reusable = prior.and_then(|(shot, stamps)| {
                shot.files.get(&path).filter(|_| stamps.get(&path) == Some(&stamp))
            });
            let digest = if let Some(old) = reusable {
                old.digest.clone()
            } else {
                use sha2::{Digest, Sha256};
                use std::io::{Read, Write};
                let mut src = kuvo_os::files::open_plain(&entry.path())?;
                let mut tmp = tempfile::NamedTempFile::new_in(cache)?;
                let mut hash = Sha256::new();
                let mut buf = vec![0; 65536];
                loop {
                    let n = src.read(&mut buf)?;
                    if n == 0 { break; }
                    hash.update(&buf[..n]);
                    tmp.write_all(&buf[..n])?;
                }
                if kuvo_os::files::opened_file_stamp(&src)? != stamp {
                    return Err(io::Error::other("The project changed while Kuvo was copying it. Try again."));
                }
                let digest = hex::encode(hash.finalize());
                let content = cache.join(&digest);
                if !content.try_exists()? {
                    tmp.persist_noclobber(content).map_err(|e| e.error)?;
                }
                digest
            };
            if stamp.predates_scan(started) { current.insert(path.clone(), stamp); }
            files.insert(
                path,
                File {
                    digest,
                    mode: mode.into(),
                },
            );
        }
    }
    disk.check(files.keys().map(String::as_str))?;
    Ok(Snapshot {
        git: None,
        files,
        left,
    })
}

fn protected(left: &BTreeSet<String>, name: &str) -> bool {
    Path::new(name)
        .ancestors()
        .filter_map(Path::to_str)
        .any(|s| left.contains(s))
}
fn unavailable(folder: &Path, name: &str) -> io::Result<bool> {
    if !valid(name) {
        return Err(damaged());
    }
    if super::live::behind_link(folder, name) {
        return Ok(true);
    }
    match fs::symlink_metadata(folder.join(name)) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// An excluded path carries its arrival value in both trees. A seed for
/// saving bandwidth is not necessarily that arrival (e.g. a third hop).
impl Snapshot {
    pub(super) fn carry(
        &mut self,
        folder: &Path,
        cache: &Path,
        arrival: &Self,
        saved: &Path,
    ) -> io::Result<()> {
        let mut excluded = self.left.clone();
        let preserve = |old: &BTreeMap<String, File>,
                        current: &BTreeMap<String, File>,
                        excluded: &BTreeSet<String>|
         -> io::Result<BTreeMap<String, Option<File>>> {
            let mut delta = BTreeMap::new();
            for name in old.keys().chain(current.keys()) {
                if !valid(name) {
                    return Err(damaged());
                }
                if protected(excluded, name) {
                    delta.insert(name.clone(), old.get(name).cloned());
                }
            }
            Ok(delta)
        };
        match (&mut self.git, &arrival.git) {
            (Some(now), Some(before)) => {
                let git = Git::scratch(folder, cache)?;
                if cache != saved
                    && [&before.work, &before.index]
                        .iter()
                        .any(|id| git.run(&["cat-file", "-e", id]).is_err())
                {
                    let pack = git.index_path()?.with_file_name("arrival");
                    let original = Git::scratch(folder, saved)?;
                    original.send(
                        &Trees {
                            head: None,
                            ..before.clone()
                        },
                        None,
                        &pack,
                    )?;
                    git.import(&pack)?;
                }
                let old = git.tree(&before.work)?;
                let current = git.tree(&now.work)?;
                for name in old.keys() {
                    if !current.contains_key(name) && unavailable(folder, name)? {
                        excluded.insert(name.clone());
                    }
                }
                if excluded.is_empty() {
                    return Ok(());
                }
                for (tree, prior) in [
                    (&mut now.work, &before.work),
                    (&mut now.index, &before.index),
                ] {
                    let delta = preserve(&git.tree(prior)?, &git.tree(tree)?, &excluded)?;
                    if !delta.is_empty() {
                        *tree = git.patch_tree(Some(tree), &delta, tree.len())?;
                    }
                }
                git.retain(now)?;
            }
            (None, None) => {
                for name in arrival.files.keys() {
                    if !self.files.contains_key(name) && unavailable(folder, name)? {
                        excluded.insert(name.clone());
                    }
                }
                for (name, file) in preserve(&arrival.files, &self.files, &excluded)? {
                    if let Some(file) = file {
                        if !pack::valid_id(&file.digest) {
                            return Err(damaged());
                        }
                        let here = cache.join(&file.digest);
                        let original = saved.join(&file.digest);
                        if !here.try_exists()? && original.try_exists()? {
                            if !pack::verified(&original, &file.digest)? {
                                return Err(damaged());
                            }
                            kuvo_store::files::link_synced(&original, &here)?;
                        }
                        self.files.insert(name, file);
                    } else {
                        self.files.remove(&name);
                    }
                }
            }
            _ => return Err(damaged()),
        }
        self.left = excluded;
        Ok(())
    }

    pub fn pack(
        &self,
        folder: &Path,
        cache: &Path,
        prior: Option<&Self>,
        into: &Path,
    ) -> io::Result<pack::Built> {
        let mut shot = self.clone();
        if let Some(arrival) = prior {
            shot.carry(folder, cache, arrival, cache)?;
        }
        shot.encode(folder, cache, prior, into)
    }

    fn encode(
        &self,
        folder: &Path,
        cache: &Path,
        prior: Option<&Self>,
        into: &Path,
    ) -> io::Result<pack::Built> {
        self.pack_from(folder, cache, prior, into, None)
    }
    pub fn pack_from(
        &self,
        folder: &Path,
        cache: &Path,
        prior: Option<&Self>,
        into: &Path,
        original: Option<&Self>,
    ) -> io::Result<pack::Built> {
        let stage = tempfile::Builder::new().prefix("trip-").tempdir_in(cache)?;
        let bundle = stage.path().join("objects");
        let payloads = stage.path().join("files");
        let mut manifest = pack::Manifest {
            format_version: 2,
            original: original
                .map(|old| Earlier::between(old, self, folder, cache))
                .transpose()?,
            git: self.git.is_some(),
            deletions: true,
            ..Default::default()
        };
        if let Some(trees) = &self.git {
            let have = prior.and_then(|p| p.git.as_ref());
            let git = Git::scratch(folder, cache)?;
            let changes = git.delta(trees, have)?;
            manifest.bundle = git.send_changes(&changes, have, &bundle)?;
            manifest.remote = changes
                .setup
                .as_ref()
                .and_then(|setup| setup.origin.clone());
            manifest.trip = Some(changes);
        } else {
            let before = prior.map(|p| &p.files);
            for (path, file) in &self.files {
                if before.and_then(|files| files.get(path)) == Some(file) {
                    continue;
                }
                let dest = payloads.join(path);
                fs::create_dir_all(dest.parent().ok_or_else(damaged)?)?;
                kuvo_store::files::link_synced(&cache.join(&file.digest), &dest)?;
                manifest.files.insert(
                    path.clone(),
                    pack::Entry {
                        digest: file.digest.clone(),
                        sent: true,
                        env: false,
                        exec: file.mode == "100755",
                    },
                );
            }
            for path in before
                .into_iter()
                .flat_map(|files| files.keys())
                .filter(|p| !self.files.contains_key(*p))
            {
                manifest.files.insert(
                    path.clone(),
                    pack::Entry {
                        digest: pack::DELETED.into(),
                        sent: false,
                        exec: false,
                        env: false,
                    },
                );
            }
        }
        let (id, size) = pack::write_pack(
            into,
            &manifest,
            manifest.bundle.then_some(bundle.as_path()),
            &payloads,
        )?;
        let built = pack::Built { id, size };
        built.check()?;
        Ok(built)
    }
}

/// Make an independent repository in a new folder, including when reusing
/// objects in an older placement. Never check anything out in the older copy.
pub fn receive(
    archive: &Path,
    folder: &Path,
    prior: Option<(&Path, &Snapshot)>,
) -> io::Result<Snapshot> {
    receive_with_base(archive, folder, prior, None)
}

fn receive_with_base(
    archive: &Path,
    folder: &Path,
    prior: Option<(&Path, &Snapshot)>,
    origin: Option<&Path>,
) -> io::Result<Snapshot> {
    let parent = folder.parent().ok_or_else(damaged)?;
    let scratch = tempfile::Builder::new()
        .prefix("trip-")
        .tempdir_in(parent)?;
    let unpacked = scratch.path().join("unpacked");
    pack::unpacking(
        archive,
        &unpacked,
        &AtomicBool::new(false),
    )?;
    let manifest: pack::Manifest =
        serde_json::from_reader(fs::File::open(unpacked.join("manifest.json"))?)?;
    if manifest.format_version != 2 || manifest.git != manifest.trip.is_some() {
        return Err(damaged());
    }
    fs::create_dir(folder)?;
    if let Some(changes) = manifest.trip {
        let git = Git::at(folder);
        git.run(&["init", "--quiet"])?;
        if let Some((old, base)) = prior
            && let Some(have) = &base.git
        {
            let seed = scratch.path().join("seed");
            Git::at(old).send(have, None, &seed)?;
            git.import(&seed)?;
        }
        if manifest.bundle {
            git.import(&unpacked.join("bundle"))?;
        }
        git.restore(&changes, prior.and_then(|(_, s)| s.git.as_ref()))?;
        let trees = changes.trees;
        git.install(&trees)?;
        let setup = match (changes.setup, prior) {
            (Some(setup), _) => setup,
            (None, Some((old, _))) => git::Setup::read(&Git::at(old), &trees)?,
            _ => return Err(damaged()),
        };
        setup.install(&git, &trees)?;
        if let Some(prior) = manifest.original {
            prior.save(origin.ok_or_else(damaged)?, git.tree(&trees.work)?)?;
        }
        return Ok(Snapshot {
            git: Some(trees),
            files: BTreeMap::new(),
            left: Default::default(),
        });
    }
    let mut files = prior.map(|(_, p)| p.files.clone()).unwrap_or_default();
    let mut sent = BTreeSet::new();
    for (path, entry) in manifest.files {
        if !valid(&path) || private(&path) || entry.env {
            return Err(damaged());
        }
        if entry.digest == pack::DELETED {
            files.remove(&path);
            continue;
        }
        if !entry.sent || !pack::valid_id(&entry.digest) {
            return Err(damaged());
        }
        sent.insert(path.clone());
        files.insert(
            path,
            File {
                digest: entry.digest,
                mode: if entry.exec { "100755" } else { "100644" }.into(),
            },
        );
    }
    Disk::here(folder)?.check(files.keys().map(String::as_str))?;
    if let Some(prior) = manifest.original {
        prior.save(origin.ok_or_else(damaged)?, files.clone())?;
    }
    for (path, file) in &files {
        let from = if sent.contains(path) {
            unpacked.join("files")
        } else {
            prior.ok_or_else(damaged)?.0.to_owned()
        };
        if super::live::behind_link(&from, path) || !pack::verified(&from.join(path), &file.digest)?
        {
            return Err(damaged());
        }
        let mut src = kuvo_os::files::open_plain(&from.join(path))?;
        let mut staging = tempfile::NamedTempFile::new_in(scratch.path())?;
        io::copy(&mut src, &mut staging)?;
        let staged = staging.into_temp_path();
        if !pack::verified(&staged, &file.digest)?
            || !super::live::put_new(folder, path, &staged, file.mode == "100755")?
        {
            return Err(damaged());
        }
    }
    Ok(Snapshot {
        git: None,
        files,
        left: Default::default(),
    })
}

/// The only way to read a private overlay. The caller obtains consent from
/// the local project, never from a peer. No values enter the placement archive.
pub fn overlay(folder: &Path, name: &str, consent: bool) -> io::Result<Option<fs::File>> {
    if !consent || !overlay_name(folder, name)? {
        return Ok(None);
    }
    kuvo_os::files::open_plain(&folder.join(name)).map(Some)
}

// Listing local settings must not open them before the person consents.
fn overlay_name(folder: &Path, name: &str) -> io::Result<bool> {
    if !valid(name)
        || !source::env_like(&name.to_ascii_lowercase())
        || super::live::behind_link(folder, name)
    {
        return Ok(false);
    }
    if folder.join(".git").try_exists()? {
        let git = Git::at(folder);
        let status = git.run(&["--literal-pathspecs", "ls-files", "-v", "-z", "--", name])?;
        if let Some(flag) = status.first()
            && !git::hidden(*flag)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// A sparse checkout can have hundreds of thousands of protected names.
/// Only actual local edits belong in the message. Compare them through
/// Git's clean filters without writing the local contents as objects.
impl Snapshot {
    pub fn left_behind(&self, folder: &Path, cache: &Path) -> io::Result<(Vec<String>, usize)> {
        let mut present = BTreeSet::new();
        for name in &self.left {
            if valid(name)
                && !super::live::behind_link(folder, name)
                && fs::symlink_metadata(folder.join(name)).is_ok()
            {
                present.insert(name.clone());
            }
        }
        if let Some(trees) = &self.git
            && let Some(head) = &trees.head
            && !present.is_empty()
        {
            let git = Git::scratch(folder, cache)?;
            let committed = git.tree(head)?;
            git.run(&["read-tree", head])?;
            for name in present.clone() {
                if let Some(before) = committed.get(&name) {
                    let path = folder.join(&name);
                    let meta = fs::symlink_metadata(&path)?;
                    if meta.is_file() && before.mode != "120000" {
                        let mut data = Vec::new();
                        use std::io::Read;
                        kuvo_os::files::open_plain(&path)?.read_to_end(&mut data)?;
                        let hashed = git.pipe(
                            &["hash-object", "--stdin", &format!("--path={name}")],
                            &data,
                            None,
                        )?;
                        if utf8(&hashed.stdout)?.trim() == before.digest
                            || git.run(&["cat-file", "blob", &before.digest])? == data
                        {
                            present.remove(&name);
                        }
                    } else if meta.is_symlink()
                        && before.mode == "120000"
                        && fs::read_link(&path)?.to_str().map(str::as_bytes)
                            == Some(git.run(&["cat-file", "blob", &before.digest])?.as_slice())
                    {
                        present.remove(&name);
                    }
                }
            }
        }
        let count = present.len();
        let mut names = Vec::new();
        let mut budget = 600usize;
        for name in present.into_iter().take(20) {
            let len = serde_json::to_vec(&name)?.len() + 1;
            if len <= budget {
                budget -= len;
                names.push(name);
            }
        }
        Ok((names, count))
    }
}
