//! The directory member beside move.json. Deferred links can only name
//! entries already reconstructed within the private staging directory.

use std::{
    collections::HashSet,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

use kuvo_store::files;
use tar::Entry;

use super::session_files::checked_path;

/// A source item that cannot be reproduced on the destination. Keep its own relative name
/// through the bounded offer scan and the full archive scan, rather than parsing error text.
#[derive(Debug)]
pub(super) enum Odd {
    Link(PathBuf),
    Other(PathBuf),
}
impl Odd {
    pub fn note(&self) -> &'static str {
        match self {
            Self::Link(_) => "Has a link that can’t move",
            Self::Other(_) => "Has something that isn’t a file",
        }
    }
    pub fn why(&self, name: &str) -> String {
        let (path, problem) = match self {
            Self::Link(path) => (path, "a link that wouldn’t work on another computer"),
            Self::Other(path) => (path, "something that isn’t a file"),
        };
        format!(
            "{name}’s folder has {problem} ({}), which can’t move to another computer. Remove it, then move {name}.",
            path.display()
        )
    }
}
impl std::fmt::Display for Odd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.note())
    }
}
impl std::error::Error for Odd {}

enum Scan {
    Complete(u64),
    Bounded,
    Odd(Odd),
}
#[derive(Clone, Copy)]
enum Pass {
    Preview,
    Measure(u64),
}

impl Pass {
    // Listing destinations doesn't hold the bot. A write or lock can be
    // renamed between read_dir and inspecting its entry. The actual move
    // still requires every single entry, as well as the root in both passes.
    fn child<T>(self, read: io::Result<T>) -> io::Result<Option<T>> {
        match read {
            Err(e) if matches!(self, Self::Preview) && e.kind() == io::ErrorKind::NotFound => {
                Ok(None)
            }
            other => other.map(Some),
        }
    }
}

fn scan(folder: &Path, pass: Pass) -> io::Result<Scan> {
    if !fs::symlink_metadata(folder)?.is_dir() {
        return Err(invalid_tree());
    }
    let root = folder.canonicalize()?;
    let mut pending = vec![folder.to_owned()];
    let mut bytes = 0u64;
    let mut looked = 0usize;
    while let Some(directory) = pending.pop() {
        let entries = if directory == folder {
            fs::read_dir(&directory)?
        } else if let Some(entries) = pass.child(fs::read_dir(&directory))? {
            entries
        } else {
            continue;
        };
        for entry in entries {
            let Some(entry) = pass.child(entry)? else {
                continue;
            };
            let path = entry.path();
            looked += 1;
            if matches!(pass, Pass::Preview) && looked > 50_000 {
                return Ok(Scan::Bounded);
            }
            let Some(meta) = pass.child(fs::symlink_metadata(&path))? else {
                continue;
            };
            if meta.is_dir() {
                pending.push(path);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                if let Pass::Measure(limit) = pass
                    && bytes > limit
                {
                    return Err(io::Error::new(
                        io::ErrorKind::FileTooLarge,
                        "The move exceeds the bundle size limit.",
                    ));
                }
            } else {
                let relative = path
                    .strip_prefix(folder)
                    .map_err(|_| invalid_tree())?
                    .to_owned();
                if meta.is_symlink() {
                    if fs::read_link(&path)
                        .and_then(|to| check_relative(folder, &path, &to))
                        .and_then(|()| resolve_inside(&root, &path))
                        .is_err()
                    {
                        return Ok(Scan::Odd(Odd::Link(relative)));
                    }
                } else {
                    return Ok(Scan::Odd(Odd::Other(relative)));
                }
            }
        }
    }
    Ok(Scan::Complete(bytes))
}
pub(super) fn first_odd(folder: &Path) -> io::Result<Option<Odd>> {
    match scan(folder, Pass::Preview)? {
        Scan::Odd(odd) => Ok(Some(odd)),
        Scan::Complete(_) | Scan::Bounded => Ok(None),
    }
}
pub(super) fn measure(folder: &Path, limit: u64) -> io::Result<u64> {
    match scan(folder, Pass::Measure(limit))? {
        Scan::Complete(bytes) => Ok(bytes),
        Scan::Odd(odd) => Err(io::Error::new(io::ErrorKind::InvalidData, odd)),
        Scan::Bounded => Err(invalid_tree()),
    }
}

pub(super) struct Staging<'a> {
    label: &'a str,
    root: &'a Path,
    kept: HashSet<PathBuf>,
    links: Vec<Link>,
    has_folder: bool,
}

enum Link {
    Symbolic { path: PathBuf, relative: PathBuf },
    Hard { path: PathBuf, target: PathBuf },
}

impl<'a> Staging<'a> {
    pub(super) fn new(label: &'a str, root: &'a Path) -> Self {
        Self {
            label,
            root,
            kept: HashSet::new(),
            links: Vec::new(),
            has_folder: false,
        }
    }

    pub(super) fn accept(
        &mut self,
        name: &str,
        entry: &mut Entry<'_, impl Read>,
    ) -> io::Result<bool> {
        let kind = entry.header().entry_type();
        if name == self.label {
            if self.has_folder || !kind.is_dir() || entry.size() != 0 {
                return Err(invalid_tree());
            }
            files::create_private_dirs(self.root)?;
            self.has_folder = true;
            return Ok(true);
        }
        let Some(relative) = member(self.label, name) else {
            return Ok(false);
        };
        let path = checked_path(self.root, relative)?;
        if !self.kept.insert(path.clone()) {
            return Err(invalid_tree());
        }
        if kind.is_dir() && entry.size() == 0 {
            files::create_private_dirs(&path)?;
        } else if kind.is_file() {
            // Bind the extracted file to the verified bundle before arrival
            // can rewrite local bot settings. A short write cannot become
            // the expected contents of a later activation.
            use sha2::{Digest, Sha256};
            let mut expected = Sha256::new();
            let size = entry.size();
            files::write_generated_new(&path, |out| {
                let mut buf = vec![0; 65536];
                let mut copied = 0;
                loop {
                    let n = entry.read(&mut buf)?;
                    if n == 0 { break; }
                    expected.update(&buf[..n]);
                    out.write_all(&buf[..n])?;
                    copied += n as u64;
                }
                if copied != size { return Err(invalid_tree()); }
                Ok(())
            })?;
            let mut actual = Sha256::new();
            io::copy(&mut kuvo_os::files::open_plain(&path)?, &mut actual)?;
            if actual.finalize() != expected.finalize() { return Err(invalid_tree()); }
        } else if entry.size() == 0 && (kind.is_symlink() || kind.is_hard_link()) {
            let link = entry.link_name()?.ok_or_else(invalid_tree)?;
            if kind.is_symlink() {
                check_relative(self.root, &path, &link)?;
                self.links.push(Link::Symbolic {
                    path,
                    relative: link.into_owned(),
                });
            } else {
                let target = link
                    .to_str()
                    .and_then(|link| member(self.label, link))
                    .ok_or_else(invalid_tree)?;
                let target = checked_path(self.root, target)?;
                self.links.push(Link::Hard { path, target });
            }
        } else {
            return Err(invalid_tree());
        }
        Ok(true)
    }

    pub(super) fn seal(self) -> io::Result<()> {
        if !self.has_folder {
            return Err(invalid_tree());
        }
        let root = self.root.canonicalize()?;
        let mut pending = self.links;
        while !pending.is_empty() {
            let mut later = Vec::new();
            let mut progressed = false;
            for link in pending {
                if link.restore(&root)? {
                    progressed = true;
                } else {
                    later.push(link);
                }
            }
            if !progressed {
                return Err(invalid_tree());
            }
            pending = later;
        }
        Ok(())
    }
}

impl Link {
    fn restore(&self, root: &Path) -> io::Result<bool> {
        let (path, target) = match self {
            Self::Symbolic { path, relative } => {
                let from = path.parent().ok_or_else(invalid_tree)?;
                (path, from.join(relative))
            }
            Self::Hard { path, target } => (path, target.clone()),
        };
        let resolved = match resolve_inside(root, &target) {
            Ok(resolved) => resolved,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error),
        };
        let parent = path.parent().ok_or_else(invalid_tree)?;
        files::create_private_dirs(parent)?;
        if !parent.canonicalize()?.starts_with(root) {
            return Err(invalid_tree());
        }
        let meta = resolved.metadata()?;
        match self {
            Self::Symbolic { relative, .. } => {
                files::restore_symbolic_link(path, relative, meta.is_dir())?
            }
            Self::Hard { .. } if meta.is_file() => files::restore_hard_link(path, &resolved)?,
            Self::Hard { .. } => return Err(invalid_tree()),
        }
        Ok(true)
    }
}

fn member<'a>(prefix: &str, entry: &'a str) -> Option<&'a str> {
    entry.strip_prefix(prefix)?.strip_prefix('/')
}

fn check_relative(root: &Path, path: &Path, to: &Path) -> io::Result<()> {
    let here = path.parent().ok_or_else(invalid_tree)?;
    let mut depth = here
        .strip_prefix(root)
        .map_err(|_| invalid_tree())?
        .components()
        .count();
    for part in to.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(_) => depth += 1,
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return Err(invalid_tree()),
        }
    }
    Ok(())
}

fn resolve_inside(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let target = path.canonicalize()?;
    if !target.starts_with(root) || target == root {
        return Err(invalid_tree());
    }
    Ok(target)
}

fn invalid_tree() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "It brought a wake-up folder with a link or entry that would not work on this computer.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_preview_can_skip_a_child_renamed_during_the_scan() -> io::Result<()> {
        use io::ErrorKind::{FileTooLarge, NotFound, PermissionDenied};

        let folder = tempfile::tempdir()?;
        let pending = folder.path().join(".bot.lock.pending");
        fs::create_dir(&pending)?;
        let entry = fs::read_dir(folder.path())?.next().unwrap()?;
        fs::rename(&pending, folder.path().join(".bot.lock"))?;

        let inspect = || fs::symlink_metadata(entry.path());
        assert!(Pass::Preview.child(inspect())?.is_none());
        assert!(Pass::Preview.child(fs::read_dir(&pending))?.is_none());
        assert_eq!(
            Pass::Measure(100).child(inspect()).unwrap_err().kind(),
            NotFound
        );
        assert_eq!(first_odd(&pending).unwrap_err().kind(), NotFound);
        assert_eq!(
            Pass::Preview
                .child::<()>(Err(PermissionDenied.into()))
                .unwrap_err()
                .kind(),
            PermissionDenied
        );

        fs::write(folder.path().join("notes.md"), b"kept")?;
        assert_eq!(measure(folder.path(), 4)?, 4);
        assert_eq!(measure(folder.path(), 3).unwrap_err().kind(), FileTooLarge);
        Ok(())
    }
}
