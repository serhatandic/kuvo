//! A version of the app made ready beside the one that's open: its pack downloaded (and gone on with
//! where it stopped), checked against the signed manifest, unpacked under a name nothing opens, tried,
//! and only then put under its own. Nothing here changes which version opens.

use std::{
    fs::{self, File},
    io::{self, Read, Seek as _, SeekFrom, Write as _},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};

use kuvo_installed_app::{
    ASKED, App, PROGRAM,
    versions::{CARRIED_LAUNCHER, PICTURE, RELEASE, beside, discard, patiently, remove_folder},
};
use kuvo_os::{platform::available_space, process, threads};
use kuvo_store::{files, home::Home};
use sha2::{Digest, Sha256};

use crate::{
    fleet::{Candidate, Fetcher},
    manifest::AppPack,
    staging,
};

/// A version that's being made ready by an update. (Not `.new`: a setup takes those away, and one that
/// comes meanwhile isn't held up by what this has open.)
pub const NEXT: &str = ".next";
/// In a version's folder, the sum of the pack it was made from: what says it's whole and which it is.
use kuvo_installed_app::versions::MADE_FROM;
/// What stays free on the disk besides: agents work there too.
const ROOM: u64 = 500_000_000;
/// How long the new version has to say what it is. (Its first run is also a virus scan's first look.)
const ANSWERS: Duration = Duration::from_secs(90);
/// How long a download may say nothing.
const SILENT: Duration = Duration::from_secs(60);
/// How long one try at a download goes on for; the next goes on from there.
const DOWNLOADS: Duration = Duration::from_secs(3600);

/// What an update is made ready from.
pub struct Target {
    pub version: String,
    pub pack: AppPack,
    /// The signed release that names it, and whose box runs here or is ready to.
    pub release: Candidate,
}

/// Why a version isn't ready, in a sentence for a person.
#[derive(Debug)]
pub enum Problem {
    /// Something else is changing the app: it wins, and this goes on later.
    GivesWay,
    Said(String),
}

impl From<io::Error> for Problem {
    fn from(error: io::Error) -> Self {
        use io::ErrorKind::{PermissionDenied, QuotaExceeded, ReadOnlyFilesystem, StorageFull};
        Self::Said(match error.kind() {
            StorageFull | QuotaExceeded => "There isn’t enough space on this disk for Kuvo’s new version. It goes on by itself once there is.".into(),
            PermissionDenied | ReadOnlyFilesystem => "Kuvo’s new version can’t be put in its folder, which can’t be written to.".into(),
            _ => format!("Kuvo’s new version couldn’t be made ready: {error}."),
        })
    }
}

/// What the program of a version lacks on this computer, in a sentence; none where it lacks nothing.
fn lacks(program: &Path) -> io::Result<Option<String>> {
    #[cfg(target_os = "linux")]
    {
        use kuvo_installed_app::linux::lacks::{Packages, lacks, lacks_line};
        Ok(lacks(program)?.map(|lacks| lacks_line(&lacks, Packages::here())))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = program;
        Ok(None)
    }
}

pub struct Place {
    /// A test's home, whose updates it may cut short.
    pub scratch: bool,
    pub home: Home,
    pub app: App,
    pub keys: Vec<String>,
    pub fetcher: Fetcher,
}

impl Place {
    /// Where packs are downloaded to.
    pub fn downloads(&self) -> PathBuf {
        self.home.updates().join("app")
    }

    /// Whether `version` is ready here, made from `pack`.
    pub fn is_ready(&self, version: &str, pack: &AppPack) -> bool {
        self.app.program(version).is_some() && fs::read_to_string(self.app.version_folder(version).join(MADE_FROM)).is_ok_and(|from| from.trim() == pack.sha256)
    }

    /// Where the power goes, in a test: the updater is gone at once at the step the test named, the once.
    pub fn cut(&self, step: &str) {
        let named = self.home.run().join("test-app-cut");
        if self.scratch && fs::read_to_string(&named).is_ok_and(|cut| cut.trim() == step) {
            let _ = fs::remove_file(named);
            std::process::abort();
        }
    }

    /// The free bytes where `folder` is, or what a test says there are.
    fn free(&self, folder: &Path) -> io::Result<u64> {
        let given = self.scratch.then(|| fs::read_to_string(self.home.run().join("test-app-free")).ok()).flatten();
        given.and_then(|free| free.trim().parse().ok()).map_or_else(|| available_space(folder), Ok)
    }

    /// Whether an update made `version` ready here, from whichever pack.
    pub fn is_made(&self, version: &str) -> bool {
        self.app.version_folder(version).join(MADE_FROM).is_file()
    }

    /// Whether a setup, an install command or a removal is changing the app now.
    fn changed_elsewhere(&self) -> bool {
        !matches!(self.app.lock(Duration::ZERO), Ok(Some(_)))
    }

    fn go_on(&self) -> Result<(), Problem> {
        if self.changed_elsewhere() || self.app.current().is_none() { Err(Problem::GivesWay) } else { Ok(()) }
    }
}

/// Makes `target` ready.
pub async fn prepare(place: &Arc<Place>, target: &Arc<Target>) -> Result<(), Problem> {
    place.go_on()?;
    process::wait_for_background_memory().await;
    // (The box's own pack, whole: where the one that's kept is damaged, it's downloaded again.)
    let kept = target.release.whole_pack(&place.home, &place.keys, &place.fetcher).await?;
    let pack = download(place, target, kept.metadata()?.len()).await?;
    let next = beside(&place.app.version_folder(&target.version), NEXT);
    let made = {
        let (place, target, next) = (place.clone(), target.clone(), next.clone());
        threads::own_thread("app-update", move || {
            process::lower_this_thread();
            if place.app.is_mac() { unpack_bundle(&place, &target, pack, &next) } else { unpack_whole(&place, &target, pack, kept, &next) }
        })
        .await?
    };
    place.cut("unpacked");
    let tried = match made {
        Ok(()) => try_it(place, target, &next).await,
        Err(problem) => Err(problem),
    };
    let (place, target) = (place.clone(), target.clone());
    threads::own_thread("app-update", move || {
        let put = tried.and_then(|()| put_in_place(&place, &target, &next));
        // (What isn't in its place is taken away, so it never fills the disk. Where it's held, the next
        // try takes it.)
        let _ = remove_folder(&next);
        if put.is_ok() {
            let _ = fs::remove_dir_all(place.downloads());
        }
        put
    })
    .await?
}

// MARK: Downloading

/// The pack, whole, as the signed manifest says it. What was downloaded before goes on from there.
async fn download(place: &Arc<Place>, target: &Arc<Target>, kept: u64) -> Result<File, Problem> {
    let path = place.downloads().join(format!("{}.part", target.pack.sha256));
    let (there, asked) = (place.clone(), target.clone());
    let (mut file, mut have) = threads::own_thread("app-update", {
        let path = path.clone();
        move || begin_download(&there, &asked, &path, kept)
    })
    .await??;
    let client = reqwest::Client::builder().connect_timeout(Duration::from_secs(30)).read_timeout(SILENT).build().map_err(io::Error::other)?;
    let mut tries = [Duration::from_secs(5), Duration::from_secs(20)].into_iter();
    let until = tokio::time::Instant::now() + DOWNLOADS;
    while have < target.pack.size {
        place.go_on()?;
        let went = tokio::time::timeout_at(until, go_on_from(&client, place, &target.pack, &mut file, &mut have)).await;
        match went.unwrap_or_else(|_| Err(Problem::Said("Kuvo’s new version couldn’t be downloaded: the connection is too slow. It goes on by itself.".into()))) {
            Ok(()) => {}
            Err(Problem::Said(_)) if tries.len() > 0 => tokio::time::sleep(tries.next().unwrap_or_default()).await,
            Err(problem) => return Err(problem),
        }
    }
    let asked = target.clone();
    threads::own_thread("app-update", move || {
        process::lower_this_thread();
        file.sync_all()?;
        match check(&mut file, &asked.pack) {
            Ok(()) => Ok(file),
            // (Whatever is wrong with it, it isn't gone on with.)
            Err(problem) => {
                drop(file);
                let _ = fs::remove_file(&path);
                Err(problem)
            }
        }
    })
    .await?
}

fn begin_download(place: &Place, target: &Target, path: &Path, kept: u64) -> Result<(File, u64), Problem> {
    let folder = place.downloads();
    files::create_private_dirs(&folder)?;
    // (Another version's, which isn't wanted any more.)
    for other in fs::read_dir(&folder)?.flatten().filter(|other| other.path() != path) {
        let _ = fs::remove_file(other.path());
    }
    let mut file = File::options().create(true).truncate(false).read(true).write(true).open(path)?;
    let mut have = file.metadata()?.len();
    if have > target.pack.size {
        file.set_len(0)?;
        have = 0;
    }
    file.seek(SeekFrom::Start(have))?;
    let left = target.pack.size - have;
    // (What its files take, and the box's release beside them: its pack, and its program out of it.)
    let needed = left + target.pack.unpacked + kept * 4 + ROOM;
    for folder in [&folder, &place.app.versions()] {
        let free = place.free(folder)?;
        if free < needed {
            return Err(Problem::Said(format!("There isn’t enough space on this disk for Kuvo’s new version: {} MB more are needed. It goes on by itself once there is.", (needed - free).div_ceil(1_000_000))));
        }
    }
    Ok((file, have))
}

async fn go_on_from(client: &reqwest::Client, place: &Place, pack: &AppPack, file: &mut File, have: &mut u64) -> Result<(), Problem> {
    let unreached = |error: reqwest::Error| Problem::Said(match error.status() {
        Some(status) => format!("Kuvo’s new version couldn’t be downloaded: the server answered {}. It’s tried again by itself.", status.as_u16()),
        None => "Kuvo’s new version couldn’t be downloaded. It’s tried again by itself.".into(),
    });
    let mut asked = client.get(&pack.url);
    if *have > 0 {
        asked = asked.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let mut answer = asked.send().await.map_err(unreached)?;
    let goes_on = answer.status() == reqwest::StatusCode::PARTIAL_CONTENT
        && answer.headers().get(reqwest::header::CONTENT_RANGE).and_then(|range| range.to_str().ok()).is_some_and(|range| range.starts_with(&format!("bytes {have}-")));
    if !goes_on {
        // (From its start: the server doesn't go on, or has another length.)
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        *have = 0;
        if answer.status() == reqwest::StatusCode::PARTIAL_CONTENT || answer.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            return Err(Problem::Said("Kuvo’s new version couldn’t be downloaded. It’s tried again by itself.".into()));
        }
    }
    answer = answer.error_for_status().map_err(unreached)?;
    let mut looked = Instant::now();
    while let Some(chunk) = answer.chunk().await.map_err(unreached)? {
        if *have + chunk.len() as u64 > pack.size {
            file.set_len(0)?;
            file.seek(SeekFrom::Start(0))?;
            *have = 0;
            return Err(damaged());
        }
        file.write_all(&chunk)?;
        *have += chunk.len() as u64;
        if looked.elapsed() > Duration::from_secs(1) {
            place.go_on()?;
            looked = Instant::now();
        }
    }
    // (An answer that's whole and isn't the pack: a page in its place. Asked again at once, it'd be the same.)
    if *have < pack.size {
        // (And nothing of it is gone on from.)
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        *have = 0;
        return Err(Problem::Said("Kuvo’s new version couldn’t be downloaded: the server sent something else. It’s tried again by itself.".into()));
    }
    Ok(())
}

fn damaged() -> Problem {
    Problem::Said("Kuvo’s new version was damaged on its way here, so it wasn’t used. It’s downloaded again by itself.".into())
}

/// The file is the pack the signed manifest names, to the byte.
fn check(file: &mut File, pack: &AppPack) -> Result<(), Problem> {
    file.seek(SeekFrom::Start(0))?;
    let mut sum = Sha256::new();
    let size = io::copy(&mut (&mut *file).take(pack.size + 1), &mut sum)?;
    if size != pack.size || format!("{:x}", sum.finalize()) != pack.sha256 {
        return Err(damaged());
    }
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}

// MARK: Unpacking

/// Everything a version is, in `next`, on the disk.
fn unpack_whole(place: &Place, target: &Target, pack: File, kept: File, next: &Path) -> Result<(), Problem> {
    remove_folder(next)?;
    fs::create_dir(next)?;
    unpack(pack, next, target.pack.unpacked, &mut || place.go_on())?;
    place.go_on()?;
    let release = next.join(RELEASE);
    fs::create_dir(&release)?;
    if !cfg!(windows) {
        fs::rename(next.join(INSTALLER), release.join(INSTALLER))?;
    }
    carry_release(place, target, kept, &release)?;
    fs::write(next.join(MADE_FROM), &target.pack.sha256)?;
    files::sync_tree(next, &place.app.versions())?;
    Ok(())
}

/// A version's program in its folder `next`: a Mac's is in its bundle.
fn program_in(place: &Place, next: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    if place.app.is_mac() {
        use kuvo_installed_app::mac::{BUNDLE, Info};
        let bundle = next.join(BUNDLE);
        return Info::of(&bundle).map_or_else(|| bundle.join("Contents/MacOS/kuvo"), |info| info.program(&bundle));
    }
    let _ = place;
    next.join(PROGRAM)
}

/// A Mac's version in `next`: its bundle, out of the pack as `ditto` packed it (the signature and the
/// notarization stay whole), named so that macOS passes it over until it's where the app is. It's Kuvo,
/// the version the release says, signed as the one in place is, and made for this Mac.
fn unpack_bundle(place: &Place, target: &Target, pack: File, next: &Path) -> Result<(), Problem> {
    #[cfg(target_os = "macos")]
    {
        use kuvo_installed_app::mac::{BUNDLE, Info, verify};
        drop(pack);
        remove_folder(next)?;
        fs::create_dir(next)?;
        let unpacked = next.join("unpacked");
        let path = place.downloads().join(format!("{}.part", target.pack.sha256));
        let done = std::process::Command::new("/usr/bin/ditto").args(["-x", "-k"]).arg(&path).arg(&unpacked).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status()?;
        place.go_on()?;
        let found: Vec<_> = fs::read_dir(&unpacked).into_iter().flatten().flatten().map(|entry| entry.path()).collect();
        let [bundle] = &found[..] else { return Err(wrong()) };
        if !done.success() || bundle.extension().is_none_or(|kind| kind != "app") || !fs::symlink_metadata(bundle).is_ok_and(|there| there.is_dir()) {
            return Err(wrong());
        }
        fs::rename(bundle, next.join(BUNDLE))?;
        fs::remove_dir(&unpacked)?;
        let new = next.join(BUNDLE);
        let (Some(info), Some(there)) = (Info::of(&new), place.app.bundle()) else { return Err(wrong()) };
        if info.version != target.version {
            return Err(wrong());
        }
        verify(&new, &there).map_err(Problem::Said)?;
        fs::write(next.join(MADE_FROM), &target.pack.sha256)?;
        files::sync_tree(next, &place.app.versions())?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (place, target, pack, next);
        Err(wrong())
    }
}

/// What installs the box's release on Linux, as the version it's for has it.
const INSTALLER: &str = "kuvo-install";
/// A pack's files: those and no others, each a plain one, and all of them.
const PARTS: &[&str] = if cfg!(windows) { &[PROGRAM, CARRIED_LAUNCHER] } else { &[PROGRAM, CARRIED_LAUNCHER, PICTURE, INSTALLER] };

/// Takes an app pack's files out into `folder`. They're the parts of a version and nothing else: no
/// folders, no links and no other names, so nothing in a pack says where anything goes. Never more than
/// the manifest says they take.
fn unpack(pack: impl Read, folder: &Path, most: u64, go_on: &mut dyn FnMut() -> Result<(), Problem>) -> Result<(), Problem> {
    // (The files' own sizes, and a pack's headers beside them.)
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(pack).take(most + 64 * 1024));
    let mut left = most;
    let mut found = Vec::new();
    for entry in archive.entries()? {
        go_on()?;
        let mut entry = entry?;
        let name = entry.path_bytes().into_owned();
        let Some(part) = PARTS.iter().find(|part| part.as_bytes() == name && !found.contains(part)) else { return Err(wrong()) };
        if !entry.header().entry_type().is_file() || entry.size() == 0 || entry.size() > left {
            return Err(wrong());
        }
        left -= entry.size();
        let mut open = File::options();
        open.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, if *part == PICTURE { 0o644 } else { 0o755 });
        let mut file = open.open(folder.join(part))?;
        if io::copy(&mut entry, &mut file)? != entry.size() {
            return Err(wrong());
        }
        found.push(part);
    }
    if found.len() == PARTS.len() { Ok(()) } else { Err(wrong()) }
}

fn wrong() -> Problem {
    Problem::Said("Kuvo’s new version isn’t packed as it should be, so it wasn’t used.".into())
}

/// The box's release as a version carries it, to set this computer's Kuvo up or repair it: made from the
/// pack the box runs from, so it isn't downloaded twice, and checked as one that came with an install is.
fn carry_release(place: &Place, target: &Target, mut pack: File, folder: &Path) -> Result<(), Problem> {
    fs::write(folder.join(staging::SIGNED), target.release.envelope())?;
    pack.seek(SeekFrom::Start(0))?;
    io::copy(&mut pack, &mut File::create_new(folder.join(target.release.pack_name()?))?)?;
    pack.seek(SeekFrom::Start(0))?;
    let programs: &[(&str, &str)] = if cfg!(windows) { &[("bin/kuvo-box.exe", "kuvo-box.exe"), ("bin/libunwind.dll", "libunwind.dll")] } else { &[("bin/kuvo-box", "kuvo-install-bin")] };
    staging::take_out(pack, programs, folder)?;
    staging::check_install_media(&place.home, folder, &place.keys)?;
    Ok(())
}

// MARK: Trying it

/// Runs the new version's program where it is, with a deadline: that it loads here, and that it's the
/// version its release says.
async fn try_it(place: &Arc<Place>, target: &Target, next: &Path) -> Result<(), Problem> {
    let program = program_in(place, next);
    let asked = program.clone();
    if let Some(lacks) = threads::own_thread("app-update", move || lacks(&asked)).await?? {
        return Err(Problem::Said(lacks));
    }
    let not_here = || Problem::Said(format!("Kuvo’s new version doesn’t run on this {}.", kuvo_os::platform::KIND_NAME));
    let mut command = process::background_command(&program);
    command.arg(ASKED).current_dir(place.home.root()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("KUVO_") {
            command.env_remove(name);
        }
    }
    let child = command.spawn().map_err(|_| not_here())?;
    let answered = tokio::time::timeout(ANSWERS, child.wait_with_output());
    let said = tokio::select! {
        said = answered => said.map_err(|_| not_here())?.map_err(|_| not_here())?,
        () = given_way(place) => return Err(Problem::GivesWay),
    };
    if said.status.success() && String::from_utf8_lossy(&said.stdout).trim() == target.version { Ok(()) } else { Err(not_here()) }
}

async fn given_way(place: &Place) {
    while place.go_on().is_ok() {
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

/// Under its own name from here, whole.
fn put_in_place(place: &Place, target: &Target, next: &Path) -> Result<(), Problem> {
    let Some(_lock) = place.app.lock(Duration::from_secs(5))? else { return Err(Problem::GivesWay) };
    let whole = place.app.version_folder(&target.version);
    // (Where a setup put this very version there meanwhile, it's that one.)
    if place.app.current().is_none_or(|current| current == target.version) {
        return Err(Problem::GivesWay);
    }
    if whole.exists() {
        discard(&whole)?;
    }
    patiently(|| fs::rename(next, &whole))?;
    files::sync_parent(&whole)?;
    place.cut("in its place");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packed(entries: &[(&str, tar::EntryType, &[u8])]) -> Vec<u8> {
        let mut archive = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (name, kind, bytes) in entries {
            let mut header = tar::Header::new_gnu();
            // (Written as it is: the builder itself refuses names that lead out.)
            header.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            header.set_entry_type(*kind);
            header.set_mode(0o4777);
            header.set_size(bytes.len() as u64);
            if *kind == tar::EntryType::Symlink {
                header.set_link_name("/etc/passwd").unwrap();
            }
            header.set_cksum();
            archive.append(&header, *bytes).unwrap();
        }
        archive.into_inner().unwrap().finish().unwrap()
    }

    fn all() -> Vec<(&'static str, tar::EntryType, &'static [u8])> {
        PARTS.iter().map(|part| (*part, tar::EntryType::Regular, b"1234".as_slice())).collect()
    }

    fn taken(pack: &[u8], most: u64) -> (Result<(), Problem>, tempfile::TempDir) {
        let scratch = tempfile::tempdir().unwrap();
        let folder = scratch.path().join("v_0.8.1.next");
        fs::create_dir(&folder).unwrap();
        (unpack(pack, &folder, most, &mut || Ok(())), scratch)
    }

    #[test]
    fn a_pack_is_the_parts_of_a_version_and_nothing_else() {
        let most = 4 * PARTS.len() as u64;
        let (done, scratch) = taken(&packed(&all()), most);
        done.unwrap();
        let folder = scratch.path().join("v_0.8.1.next");
        assert_eq!(fs::read_dir(&folder).unwrap().count(), PARTS.len());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            assert_eq!(fs::metadata(folder.join(PROGRAM)).unwrap().permissions().mode() & 0o7777, 0o755, "the pack says nothing of how it's run");
        }
        for (name, kind) in [
            ("../evil", tar::EntryType::Regular),
            ("/tmp/evil", tar::EntryType::Regular),
            ("./kuvo", tar::EntryType::Regular),
            ("box-release/boxes.json", tar::EntryType::Regular),
            (MADE_FROM, tar::EntryType::Regular),
            ("box-release", tar::EntryType::Directory),
            ("evil", tar::EntryType::Symlink),
            (PROGRAM, tar::EntryType::Regular),
        ] {
            for first in [true, false] {
                let mut entries = all();
                let bytes: &[u8] = if kind.is_file() { b"evil" } else { b"" };
                entries.insert(if first { 0 } else { entries.len() }, (name, kind, bytes));
                let (done, scratch) = taken(&packed(&entries), 1000);
                assert!(matches!(done, Err(Problem::Said(_))), "{name} {kind:?}");
                assert_eq!(fs::read_dir(scratch.path()).unwrap().count(), 1, "{name}: nothing beside the folder");
            }
        }
        // (Its program as a link to somewhere else.)
        let mut linked = all();
        linked[0] = (PROGRAM, tar::EntryType::Symlink, b"");
        assert!(taken(&packed(&linked), most).0.is_err());
        assert!(taken(&packed(&all()[1..]), most).0.is_err(), "its program is missing");
    }

    #[test]
    fn a_pack_never_unpacks_to_more_than_its_manifest_says() {
        let most = 4 * PARTS.len() as u64;
        assert!(taken(&packed(&all()), most - 1).0.is_err());
        let zeros = vec![0u8; 50_000_000];
        let mut entries = all();
        entries[0].2 = &zeros;
        let (done, scratch) = taken(&packed(&entries), 1_000_000);
        assert!(done.is_err());
        assert_eq!(fs::read_dir(scratch.path().join("v_0.8.1.next")).unwrap().count(), 0, "not begun");
        let cut = packed(&all());
        assert!(taken(&cut[..cut.len() / 2], most).0.is_err(), "cut short");
    }
}
