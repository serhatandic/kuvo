//! Copy policy for artifact versions: secrets, git-ignored files, git-tracked code,
//! and the free-space floor, matching `artifacts/policy.ts`.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::kinds::basename;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NoCopy { Secret, Ignored, Git, TooBig, LowDisk, Cleared }

impl NoCopy {
    pub fn is_private(self) -> bool { matches!(self, Self::Secret | Self::Ignored) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskSpace { pub free: u64, pub total: u64 }

pub type DiskProbe = Arc<dyn Fn() -> DiskSpace + Send + Sync>;

/// Whether a file's name or folder says it likely holds a secret.
pub fn is_secret(path: &str) -> bool {
    let name = basename(path);
    if name == ".env" || name.starts_with(".env.") { return true; }
    if let Some(dot) = name.rfind('.')
        && matches!(name[dot + 1..].to_ascii_lowercase().as_str(), "pem" | "key" | "p12" | "pfx" | "keystore" | "jks")
    {
        return true;
    }
    if let Some(rest) = name.to_ascii_lowercase().strip_prefix("id_") {
        let core = rest.strip_suffix(".pub").unwrap_or(rest);
        if !core.is_empty() && core.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
            return true;
        }
    }
    path.split(['/', '\\']).any(|part| matches!(part, ".ssh" | "keys" | ".gnupg"))
}

/// Folders whose `skills` hold coding agents' skills, not something made for you.
pub(crate) const SKILL_FOLDERS: &[&str] = &[".opencode", ".claude", "opencode", ".agents", ".codex", ".cursor", ".gemini", ".grok"];

/// Whether a file is one a person would want to see: not a secret, a log, a temporary or
/// partial file, an editor's backup or an agent's skill. The Library keeps only these, and
/// so does the outputs record for files no tool call named.
pub(crate) fn useful_file(path: &str) -> bool {
    let name = basename(path);
    if name.is_empty()
        || is_secret(path)
        || matches!(super::kinds::extension(name).as_str(), "log" | "tmp" | "swp" | "crdownload" | "part")
        || name.ends_with('~')
    {
        return false;
    }
    let parts: Vec<&str> = path.split(std::path::MAIN_SEPARATOR).collect();
    // (A bot's own are in its folder, `bots/bot_…/skills`; `path` may start at the bot.)
    let of_bot = |i: usize| parts[i - 1].starts_with("bot_") && (i == 1 || parts[i - 2] == "bots");
    !parts.iter().enumerate().any(|(i, &p)| p == "skills" && i > 0 && (SKILL_FOLDERS.contains(&parts[i - 1]) || of_bot(i)))
}

/// The free-space floor: whichever is less of 10 GiB and a tenth of the disk.
pub(crate) fn floor_of(total: u64) -> u64 { (10u64 * 1024 * 1024 * 1024).min(total / 10) }

#[derive(Default)]
struct Cache { tops: HashMap<PathBuf, Option<PathBuf>>, ignored: HashMap<PathBuf, bool> }

#[derive(Clone)]
pub struct CopyPolicy { disk: DiskProbe, cache: Arc<Mutex<Cache>> }

impl CopyPolicy {
    pub fn new(disk: DiskProbe) -> Self { Self { disk, cache: Arc::new(Mutex::new(Cache::default())) } }
    pub fn for_folder(folder: PathBuf) -> Self { Self::new(Arc::new(move || free_space(&folder))) }

    pub fn privacy(&self, path: &Path) -> Option<NoCopy> {
        if is_secret(&path.to_string_lossy()) { return Some(NoCopy::Secret); }
        let top = path.parent().and_then(|p| self.top(p));
        if top.is_some() && self.cache.lock().unwrap().ignored.get(path).copied() != Some(false) {
            return Some(NoCopy::Ignored);
        }
        None
    }

    pub async fn learn(&self, paths: &[PathBuf]) {
        let mut asks: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
        for path in paths.iter().collect::<HashSet<_>>() {
            if is_secret(&path.to_string_lossy()) || self.cache.lock().unwrap().ignored.contains_key(path) {
                continue;
            }
            if let Some(top) = path.parent().and_then(|p| self.top(p)) {
                asks.entry(top).or_default().push(path.clone());
            }
        }
        let mut set = tokio::task::JoinSet::new();
        for (top, asked) in asks {
            set.spawn(async move {
                let ignored = match check_ignore(&top, &asked).await {
                    Some(found) => found,
                    None => {
                        let mut each = HashSet::new();
                        for path in &asked {
                            if check_ignore(&top, std::slice::from_ref(path)).await.is_some_and(|f| !f.is_empty()) {
                                each.insert(path.clone());
                            }
                        }
                        each
                    }
                };
                (asked, ignored)
            });
        }
        while let Some(Ok((asked, ignored))) = set.join_next().await {
            let mut cache = self.cache.lock().unwrap();
            for path in asked {
                let flag = ignored.contains(&path);
                cache.ignored.insert(path, flag);
            }
        }
    }

    pub(crate) fn in_git(&self, path: &Path) -> bool { path.parent().and_then(|p| self.top(p)).is_some() }
    pub(crate) fn low_on(&self, size: u64) -> bool {
        let space = (self.disk)();
        space.free.saturating_sub(size) < floor_of(space.total)
    }
    pub fn space(&self) -> (u64, u64) { let s = (self.disk)(); (s.free, floor_of(s.total)) }
    fn top(&self, folder: &Path) -> Option<PathBuf> { top_locked(&mut self.cache.lock().unwrap().tops, folder) }
}

fn top_locked(tops: &mut HashMap<PathBuf, Option<PathBuf>>, folder: &Path) -> Option<PathBuf> {
    if let Some(known) = tops.get(folder) { return known.clone(); }
    let found = if folder.join(".git").exists() {
        Some(folder.to_path_buf())
    } else if let Some(parent) = folder.parent().filter(|p| *p != folder) {
        top_locked(tops, parent)
    } else {
        None
    };
    tops.insert(folder.to_path_buf(), found.clone());
    found
}

fn git_rel(top: &Path, path: &Path) -> String {
    let text = path.strip_prefix(top).unwrap_or(path).to_string_lossy();
    let text = if kuvo_os::platform::ON_WINDOWS { text.replace('\\', "/").into() } else { text };
    format!("./{text}")
}

/// Returns `None` when git refused the batch because one path is beyond a symlink.
async fn check_ignore(top: &Path, paths: &[PathBuf]) -> Option<HashSet<PathBuf>> {
    let mut input = Vec::new();
    for path in paths {
        input.extend_from_slice(git_rel(top, path).as_bytes());
        input.push(0);
    }
    let mut cmd = tokio::process::Command::new(kuvo_os::git::program());
    cmd.args(["-C"]).arg(top).args(["check-ignore", "-z", "--stdin"])
        .env("GIT_OPTIONAL_LOCKS", "0").env("GIT_TERMINAL_PROMPT", "0").env("LC_ALL", "C")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let Ok(mut child) = cmd.spawn() else { return Some(paths.iter().cloned().collect()) };
    if let Some(mut stdin) = child.stdin.take() { let _ = stdin.write_all(&input).await; }
    let Ok(Ok(output)) = tokio::time::timeout(Duration::from_secs(5), child.wait_with_output()).await else {
        return Some(paths.iter().cloned().collect());
    };
    let code = output.status.code().unwrap_or(-1);
    if code == 128 && paths.len() > 1 && String::from_utf8_lossy(&output.stderr).contains("beyond a symbolic link") {
        return None;
    }
    if code != 0 && code != 1 { return Some(paths.iter().cloned().collect()); }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let said: HashSet<&str> = stdout.split('\0').filter(|s| !s.is_empty()).collect();
    Some(paths.iter().filter(|p| said.contains(git_rel(top, p).as_str())).cloned().collect())
}

pub fn free_space(folder: &Path) -> DiskSpace {
    kuvo_os::files::disk_space(folder).map_or(DiskSpace { free: (1u64 << 53) - 1, total: (1u64 << 53) - 1 }, |space| DiskSpace { free: space.available, total: space.total })
}
