//! Files a turn changed that no tool call named (commands' outputs), matching `artifacts/turnfiles.ts`.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};

use super::kinds::strip_folder_prefix;

/// Folders whose files are never what an agent made for you (tools' own, caches).
pub const SKIPPED: &[&str] = &[
    ".git", "node_modules", ".venv", "venv", "__pycache__", ".cache", ".pytest_cache",
    ".mypy_cache", ".next", ".turbo", ".gradle", "target", "DerivedData",
];

const SCRATCH: &[&str] = &["tmp", "temp", ".tmp"];
pub(crate) const CLOCK_SLACK_MS: i64 = 2000;
const WALK_LIMIT: usize = 20_000;
const COMMIT_LIMIT: usize = 100;

/// More files than this made by commands at once are a copy, an archive, a checkout or a
/// build, not outputs: none of them are recorded.
pub(crate) const BULK: usize = 50;
/// A scan stops once it has found more than `BULK`: that many is already bulk.
pub const FILE_LIMIT: usize = BULK + 1;

pub(crate) fn is_skipped(part: &str) -> bool { SKIPPED.contains(&part) }
pub(crate) fn is_scratch_part(part: &str) -> bool { SCRATCH.contains(&part.to_ascii_lowercase().as_str()) }

/// Whether `path` is inside a scratch folder (`tmp`, `temp`, `.tmp`) of `project`.
pub(crate) fn in_scratch(path: &str, project: &str) -> bool {
    let Some(inside) = strip_folder_prefix(path, project) else { return false };
    let parts: Vec<&str> = inside.split(std::path::MAIN_SEPARATOR).collect();
    parts.len() > 1 && parts[..parts.len() - 1].iter().any(|p| is_scratch_part(p))
}

fn own_folders() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = std::env::var_os("KUVO_HOME").filter(|v| !v.is_empty()) { out.push(PathBuf::from(home)); }
    if let Some(parent) = std::env::var_os("KUVO_AGENTS_HOME").filter(|v| !v.is_empty()).and_then(|a| Path::new(&a).parent().map(Path::to_path_buf)) {
        out.push(parent);
    }
    if let Ok(raw) = std::env::var("KUVO_OWN_FOLDERS") && let Ok(list) = serde_json::from_str::<Vec<String>>(&raw) {
        out.extend(list.into_iter().filter(|e| !e.is_empty()).map(PathBuf::from));
    }
    out
}

/// Whether `path` is a database of Kuvo's own in use now, or a file beside it. It's never opened to
/// be read as a file: closing it lets go of SQLite's locks on it, and another program opening it
/// then cuts the index Kuvo is using, which ends Kuvo.
pub(crate) fn is_open_database(path: &Path) -> bool {
    is_open_in(&own_folders(), path)
}

fn is_open_in(own: &[PathBuf], path: &Path) -> bool {
    let name = path.as_os_str().to_string_lossy();
    if !["-shm", "-wal"].iter().any(|side| name.ends_with(side)) && !Path::new(&format!("{name}-shm")).exists() {
        return false;
    }
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    own.iter().any(|home| path.starts_with(home) || real(path).starts_with(real(home)))
}

/// Whether `path` is Kuvo's own, seen from a conversation in `folder`: all of its folder (`own`)
/// where the conversation's is that one or holds it, and always what Kuvo runs on (`run`).
fn is_kuvos(path: &str, folder: &str, own: &[PathBuf]) -> bool {
    let within = |inside: &Path| {
        let inside = inside.to_string_lossy();
        path == inside || strip_folder_prefix(path, &inside).is_some()
    };
    own.iter().any(|home| within(&home.join("run")) || home.starts_with(folder) && within(home))
}

async fn repository_of(folder: &Path) -> Option<PathBuf> {
    let mut at = folder.to_path_buf();
    loop {
        if tokio::fs::metadata(at.join(".git")).await.is_ok() { return Some(at); }
        if !at.pop() { return None; }
    }
}

/// Files under `folder` changed since `since_ms` (Unix ms) and `unseen` (not recorded as they
/// are now: a tool call's own aren't counted), bounded to `FILE_LIMIT`: as many means more than
/// `BULK` changed.
pub async fn changed_since(
    folder: &Path,
    since_ms: i64,
    keep: impl Fn(&str) -> bool,
    descend: impl Fn(&str) -> bool,
    unseen: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    changed_outside(&own_folders(), folder, since_ms, keep, descend, unseen).await
}

async fn changed_outside(
    own: &[PathBuf],
    folder: &Path,
    since_ms: i64,
    keep: impl Fn(&str) -> bool,
    descend: impl Fn(&str) -> bool,
    unseen: impl Fn(&Path) -> bool,
) -> Vec<PathBuf> {
    let top = repository_of(folder).await;
    let folder_str = folder.to_string_lossy().into_owned();

    let allowed = |path: &Path| -> bool {
        let path_str = path.to_string_lossy();
        let Some(rel) = strip_folder_prefix(&path_str, &folder_str) else { return false };
        !rel.split(std::path::MAIN_SEPARATOR).any(|p| is_skipped(p) || is_scratch_part(p))
            && !is_kuvos(&path_str, &folder_str, own)
    };

    let (mut found, cutoff) = (Vec::new(), since_ms.saturating_sub(CLOCK_SLACK_MS));
    if let Some(top) = top && let Some(paths) = from_git(&top, folder, cutoff).await {
        let candidates: Vec<PathBuf> = paths.into_iter()
            .filter(|p| allowed(p) && strip_folder_prefix(&p.to_string_lossy(), &folder_str).is_some_and(&keep))
            .collect();
        for chunk in candidates.chunks(32) {
            if found.len() >= FILE_LIMIT { break; }
            check_batch(chunk, cutoff, &unseen, &mut found).await;
        }
        return found;
    }

    let (mut looked, mut stack) = (0usize, vec![folder.to_path_buf()]);
    while let Some(at) = stack.pop() {
        if looked >= WALK_LIMIT || found.len() >= FILE_LIMIT { break; }
        let Ok(mut entries) = tokio::fs::read_dir(&at).await else { continue };
        let (mut pending, mut children) = (Vec::new(), Vec::new());
        while let Ok(Some(entry)) = entries.next_entry().await {
            looked += 1;
            if looked > WALK_LIMIT || found.len() >= FILE_LIMIT { break; }
            let path = entry.path();
            if !allowed(&path) { continue; }
            let path_str = path.to_string_lossy().into_owned();
            let Some(rel) = strip_folder_prefix(&path_str, &folder_str) else { continue };
            let Ok(ft) = entry.file_type().await else { continue };
            if ft.is_dir() {
                if descend(rel) { children.push(path); }
            } else if (ft.is_file() || ft.is_symlink()) && keep(rel) {
                pending.push(path);
                if pending.len() == 32 { check_batch(&pending, cutoff, &unseen, &mut found).await; pending.clear(); }
            }
        }
        if !pending.is_empty() && found.len() < FILE_LIMIT { check_batch(&pending, cutoff, &unseen, &mut found).await; }
        stack.extend(children.into_iter().rev());
    }
    found
}

async fn check_batch(paths: &[PathBuf], cutoff_ms: i64, unseen: &impl Fn(&Path) -> bool, found: &mut Vec<PathBuf>) {
    for path in paths {
        if found.len() >= FILE_LIMIT { break; }
        if let Ok(meta) = tokio::fs::metadata(path).await && meta.is_file()
            && meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .is_some_and(|d| (d.as_millis() as i64) >= cutoff_ms)
            && unseen(path)
        {
            found.push(path.clone());
        }
    }
}

async fn git_output(folder: &Path, args: &[&str]) -> Option<String> {
    let mut cmd = tokio::process::Command::new(kuvo_os::git::program());
    cmd.arg("-C").arg(folder).args(args)
        .env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), cmd.output()).await.ok()?.ok()?;
    output.status.success().then(|| String::from_utf8(output.stdout).ok()).flatten()
}

/// Commits made since `since_ms` on this worktree's HEAD, by its reflog: only `commit`s, never
/// what a merge, pull, checkout, rebase, cherry-pick or reset brought from other work.
async fn commits_since(folder: &Path, since_ms: i64) -> Vec<String> {
    let since_sec = since_ms.div_euclid(1000);
    let Some(out) = git_output(folder, &["reflog", "show", "--date=unix", "--format=%H%x09%gd%x09%gs", "HEAD", "--"]).await else {
        return Vec::new();
    };
    let mut commits = Vec::new();
    for line in out.lines().take(COMMIT_LIMIT) {
        let mut fields = line.splitn(3, '\t');
        let (Some(hash), Some(selector), Some(subject)) = (fields.next(), fields.next(), fields.next()) else { continue };
        let Some(at) = selector.rsplit_once("@{").and_then(|(_, at)| at.strip_suffix('}')?.parse::<i64>().ok()) else { continue };
        if at < since_sec { break; }
        if ["commit:", "commit (initial):", "commit (amend):"].iter().any(|kind| subject.starts_with(kind))
            && !commits.iter().any(|known| known == hash)
        {
            commits.push(hash.to_owned());
        }
    }
    commits
}

async fn from_git(top: &Path, folder: &Path, since_ms: i64) -> Option<Vec<PathBuf>> {
    let (status_out, commits) = tokio::join!(
        git_output(folder, &["status", "--porcelain=v1", "-z", "--untracked-files=all", "--", "."]),
        commits_since(folder, since_ms)
    );
    let (status_out, folder_str, mut paths) = (status_out?, folder.to_string_lossy().into_owned(), Vec::new());
    let entries: Vec<&str> = status_out.split('\0').collect();
    let mut i = 0;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.len() < 4 { continue; }
        let b = entry.as_bytes();
        if b[0] == b'R' || b[0] == b'C' { i += 1; }
        if b[0] == b'D' || b[1] == b'D' { continue; }
        let path = top.join(&entry[3..]);
        if strip_folder_prefix(&path.to_string_lossy(), &folder_str).is_some() { paths.push(path); }
    }
    let log_out = if commits.is_empty() {
        None
    } else {
        let mut args = vec!["log", "--no-walk=unsorted", "--root", "--diff-filter=ACMR", "--name-only", "-z", "--format="];
        args.extend(commits.iter().map(String::as_str));
        args.extend(["--", "."]);
        git_output(folder, &args).await
    };
    let mut listed: HashSet<PathBuf> = paths.iter().cloned().collect();
    for name in log_out.unwrap_or_default().split('\0').map(|r| r.trim_start_matches('\n')).filter(|s| !s.is_empty()) {
        let path = top.join(name);
        if strip_folder_prefix(&path.to_string_lossy(), &folder_str).is_some() && listed.insert(path.clone()) {
            paths.push(path);
        }
    }
    Some(paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_conversation_in_kuvos_own_folder_never_has_its_files_read() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let made = |name: &str| {
            let path = home.join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, name).unwrap();
            path
        };
        let own = [home.clone()];
        let found = async |folder: &Path| changed_outside(&own, folder, 0, |_| true, |_| true, |_| true).await;
        made("run/work-queue/queue.db-shm");
        made("agents/sessions/ses_a/messages-v1.sqlite");
        let report = made("bots/bot_a/workspace/report.csv");
        let queue = made("run/work-queue/queue.db");
        assert!(is_open_in(&own, &queue) && is_open_in(&own, &home.join("run/work-queue/queue.db-shm")));
        assert!(!is_open_in(&own, &report) && !is_open_in(&[root.path().join("other")], &queue));
        assert_eq!(found(root.path()).await, [] as [PathBuf; 0]);
        assert_eq!(found(&home).await, [] as [PathBuf; 0]);
        assert_eq!(found(&home.join("run/work-queue")).await, [] as [PathBuf; 0]);
        assert_eq!(found(&home.join("bots/bot_a/workspace")).await, [report]);
    }
}
