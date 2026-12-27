//! The fallback for folders without native events. A named watch stats just those
//! names. A tree watch never descends through links or reads a program's contents.
use super::{Notice, Targets, only_opened};
use crate::files::{FileStamp, file_stamp};
use notify::{
    EventKind,
    event::{CreateKind, ModifyKind, RemoveKind},
};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};
use tokio::{sync::broadcast, task::JoinHandle};

pub(super) struct Poll {
    targets: Targets,
    run: JoinHandle<()>,
}
impl Drop for Poll {
    fn drop(&mut self) {
        self.run.abort();
    }
}

impl Poll {
    pub(super) fn watches(&self, targets: &Targets) -> bool {
        &self.targets == targets && !self.run.is_finished()
    }

    pub(super) fn start(
        mut root: PathBuf,
        targets: Targets,
        notices: broadcast::Sender<Notice>,
        interval: Duration,
    ) -> Self {
        // Take the baseline before returning the subscription. Later passes don't hold
        // the registry, and even a slow filesystem gets a rest between passes.
        let mut before = snapshot(&root, &targets, &BTreeMap::new());
        let mut wanted = targets.clone();
        let run = tokio::spawn(async move {
            let mut rest = interval;
            loop {
                tokio::time::sleep(rest).await;
                let started = Instant::now();
                let read = tokio::task::spawn_blocking(move || {
                    let after = snapshot(&root, &wanted, &before);
                    let change = changes(&before, &after);
                    (root, wanted, after, change)
                });
                let Ok((folder, watching, after, change)) = read.await else {
                    return;
                };
                rest = interval.max(started.elapsed());
                root = folder;
                wanted = watching;
                before = after;
                if let Some(change) = change {
                    let lost = matches!(change, Notice::Failed(_));
                    let _ = notices.send(change);
                    if lost {
                        return;
                    }
                }
            }
        });
        Self { targets, run }
    }
}

struct Revision {
    stamp: FileStamp,
    // A small file can be rewritten in place within a single filesystem clock tick.
    recent: Option<u64>,
    fresh: bool,
}
type Snapshot = BTreeMap<PathBuf, Revision>;

fn snapshot(root: &Path, wanted: &Targets, before: &Snapshot) -> Snapshot {
    let mut files = Snapshot::new();
    let now = SystemTime::now();
    let mut pending = vec![PathBuf::new()];
    while let Some(relative) = pending.pop() {
        // A rooted selection can name the root itself or overlap another selection.
        if files.contains_key(&relative) {
            continue;
        }
        let at_root = relative.as_os_str().is_empty();
        let path = if at_root {
            root.to_owned()
        } else {
            root.join(&relative)
        };
        let Ok(stamp) = file_stamp(&path) else {
            continue;
        };
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if wanted.all && (at_root || wanted.recursive)
                || !wanted.child_names.is_empty() && at_root
            {
                if let Ok(entries) = fs::read_dir(&path) {
                    pending.extend(
                        entries
                            .flatten()
                            .filter(|entry| {
                                wanted.all || entry.file_type().is_ok_and(|kind| kind.is_dir())
                            })
                            .map(|entry| relative.join(entry.file_name())),
                    );
                }
            } else if !wanted.child_names.is_empty() && relative.components().count() == 1 {
                pending.extend(wanted.child_names.iter().map(|name| relative.join(name)));
            }
            if at_root && !wanted.recursive {
                pending.extend(wanted.names.iter().cloned());
            }
        }
        let fresh = !stamp.predates_scan(now);
        let recent = if meta.is_file()
            && stamp.size <= 4096
            && (fresh || before.get(&relative).is_some_and(|old| old.fresh))
        {
            use std::hash::{DefaultHasher, Hasher};
            let mut data = Vec::new();
            crate::files::open_payload(&path)
                .and_then(|file| file.take(4096).read_to_end(&mut data))
                .ok()
                .map(|_| {
                    let mut hash = DefaultHasher::new();
                    hash.write(&data);
                    hash.finish()
                })
        } else {
            None
        };
        files.insert(
            relative,
            Revision {
                stamp,
                recent,
                fresh,
            },
        );
    }
    files
}

fn changes(before: &Snapshot, after: &Snapshot) -> Option<Notice> {
    let root = Path::new("");
    let identity = |rev: &Revision| (rev.stamp.device, rev.stamp.file);
    if !after.contains_key(root) || before.get(root).map(identity) != after.get(root).map(identity)
    {
        return Some(Notice::Failed("watched folder moved or removed".into()));
    }
    let mut paths = Vec::new();
    for (path, now) in after {
        if path.as_os_str().is_empty() {
            continue;
        }
        let kind = match before.get(path) {
            Some(old)
                if old.stamp == now.stamp
                    && old.recent.zip(now.recent).is_none_or(|(a, b)| a == b) =>
            {
                continue;
            }
            Some(_) => EventKind::Modify(ModifyKind::Any),
            None => EventKind::Create(CreateKind::Any),
        };
        if !only_opened(path, &kind) {
            paths.push(path.clone());
        }
    }
    for path in before.keys() {
        if !after.contains_key(path) && !only_opened(path, &EventKind::Remove(RemoveKind::Any)) {
            paths.push(path.clone());
        }
    }
    (!paths.is_empty()).then_some(Notice::Changed { paths })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_named_selection_ignores_the_other_programs_in_the_folder() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["watch-me", "unrelated"] {
            fs::write(folder.path().join(name), b"program").unwrap();
        }
        let wanted = Targets {
            names: [PathBuf::new(), "watch-me".into()].into(),
            ..Targets::default()
        };
        let scan = snapshot(folder.path(), &wanted, &Snapshot::new());
        assert!(scan.contains_key(Path::new("watch-me")));
        assert!(!scan.contains_key(Path::new("unrelated")));
        assert_eq!(scan.len(), 2);
    }
}
