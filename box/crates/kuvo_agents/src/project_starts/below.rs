//! The skills in folders below a conversation's, without looking through all of a large project at each
//! turn: Git's own list of files (`.git/index`) names those that came with it. Folders near the
//! conversation's are looked in too, for what Git doesn't list, and more of them without a repository.
//! What's further down and not in Git's list isn't found.

use std::{
    collections::{BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::SystemTime,
};

/// How many folders are looked in, and how far down, with Git's list and without.
const MOST_FOLDERS: usize = 400;
const DEEPEST: usize = 2;
const DEEPEST_WITHOUT: usize = 4;
/// Folders with other people's code by the thousand, or none.
const PASSED_OVER: &[&str] = &["node_modules", "target", "dist", "build", "vendor", "Pods", "Library", "__pycache__", "venv"];
/// How many projects' lists are kept.
const MOST_KEPT: usize = 32;

/// The skills' files in `.claude/skills` of the folders below `folder`. `top`: its repository's.
pub(super) fn skills(folder: &Path, top: &Path) -> Vec<PathBuf> {
    let listed = index(top).and_then(|index| tracked(&index));
    let own = folder.join(".claude");
    let mut found: BTreeSet<PathBuf> = listed.iter().flatten().map(|path| top.join(path))
        .filter(|path| path.starts_with(folder) && !path.starts_with(&own) && path.is_file()).collect();
    let deepest = if listed.is_some() { DEEPEST } else { DEEPEST_WITHOUT };
    let mut next = vec![(folder.to_owned(), 0)];
    let mut at = 0;
    // (Those nearest first.)
    while at < next.len() && at < MOST_FOLDERS {
        let (here, depth) = next[at].clone();
        at += 1;
        if depth > 0 {
            found.extend(super::listed(&here.join(".claude/skills"), super::markdown::is_skill));
        }
        if depth == deepest {
            continue;
        }
        let Ok(entries) = fs::read_dir(&here) else { continue };
        let mut folders: Vec<_> = entries.flatten().filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| { let name = entry.file_name(); let name = name.to_string_lossy(); !name.starts_with('.') && !PASSED_OVER.contains(&&*name) })
            .map(|entry| (entry.path(), depth + 1)).collect();
        folders.sort();
        next.extend(folders);
    }
    found.into_iter().collect()
}

/// The repository's list of files. A worktree has its own, where its `.git` says.
fn index(top: &Path) -> Option<PathBuf> {
    let git = top.join(".git");
    let index = if git.is_dir() {
        git.join("index")
    } else {
        let said = super::text(&git).ok()??;
        top.join(said.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim()).join("index")
    };
    index.is_file().then_some(index)
}

type Kept = HashMap<PathBuf, (SystemTime, u64, Vec<String>)>;

/// The skills a list has, read again only once it changed. None where it can't be read whole.
fn tracked(index: &Path) -> Option<Vec<String>> {
    static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);
    let meta = fs::metadata(index).ok()?;
    let (at, size) = (meta.modified().ok()?, meta.len());
    if let Some((.., skills)) = KEPT.lock().unwrap_or_else(|kept| kept.into_inner()).get(index).filter(|kept| kept.0 == at && kept.1 == size) {
        return Some(skills.clone());
    }
    let skills = names(&fs::read(index).ok()?)?;
    let mut kept = KEPT.lock().unwrap_or_else(|kept| kept.into_inner());
    if kept.len() >= MOST_KEPT {
        kept.clear();
    }
    kept.insert(index.to_owned(), (at, size, skills.clone()));
    Some(skills)
}

/// The skills among the paths of a Git index (versions 2 to 4). None for one in another form, or
/// that has a part of its paths in another file.
fn names(bytes: &[u8]) -> Option<Vec<String>> {
    let number = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let version = number(4).filter(|version| bytes.starts_with(b"DIRC") && (2..=4).contains(version))?;
    let mut skills = Vec::new();
    let mut path: Vec<u8> = Vec::new();
    let mut at = 12;
    // (Its object's name is 20 bytes long, or 32 in a repository with SHA-256: only one of them fits.)
    let hash = if fits(bytes, version, 20)? { 20 } else { 32 };
    for _ in 0..number(8)? {
        at = entry(bytes, at, version, hash, &mut path)?;
        let text = String::from_utf8_lossy(&path);
        let name = super::plain::folded(&text);
        if name.ends_with("/skill.md") && name.contains(".claude/skills/") {
            skills.push(text.into_owned());
        }
    }
    // (`link`: what's shared by several lists is in a file beside it.)
    (bytes.get(at..at + 4) != Some(b"link")).then_some(skills)
}

/// Whether the entries end where the list's extensions or its checksum begin.
fn fits(bytes: &[u8], version: u32, hash: usize) -> Option<bool> {
    let count = u32::from_be_bytes(bytes.get(8..12)?.try_into().ok()?);
    let (mut at, mut path) = (12, Vec::new());
    for _ in 0..count {
        match entry(bytes, at, version, hash, &mut path) {
            Some(next) => at = next,
            None => return Some(false),
        }
    }
    Some(at + hash <= bytes.len() && (at + hash == bytes.len() || bytes[at..at + 4].iter().all(u8::is_ascii_alphabetic)))
}

/// Reads the entry at `at` into `path`, which has the one before it; where the next begins.
fn entry(bytes: &[u8], at: usize, version: u32, hash: usize, path: &mut Vec<u8>) -> Option<usize> {
    let flags = at + 40 + hash;
    let extended = version > 2 && bytes.get(flags)? & 0x40 != 0;
    let mut from = flags + if extended { 4 } else { 2 };
    if version == 4 {
        // (How much of the last path goes, as Git writes such a number.)
        let mut byte = *bytes.get(from)?;
        let mut gone = usize::from(byte & 0x7f);
        while byte & 0x80 != 0 {
            from += 1;
            byte = *bytes.get(from)?;
            gone = gone.checked_add(1)?.checked_mul(128)? | usize::from(byte & 0x7f);
        }
        from += 1;
        path.truncate(path.len().checked_sub(gone)?);
    } else {
        path.clear();
    }
    let length = bytes.get(from..)?.iter().position(|byte| *byte == 0)?;
    path.extend_from_slice(&bytes[from..from + length]);
    let end = from + length;
    // (Filled up to a multiple of eight, with one zero at least.)
    Some(if version == 4 { end + 1 } else { at + (end - at) / 8 * 8 + 8 })
}
