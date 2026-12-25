//! Watching bots' folders for changes made outside tool calls (commands' outputs and your
//! own edits to memory/job/skills), matching `box/src/link/artifacts/folders.ts`.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering}},
    time::Duration,
};

use kuvo_os::watch::{Notice, Options as WatchOptions, WatchHub};
use tokio::task::JoinHandle;

use super::{
    kinds::strip_folder_prefix,
    recorder::{Recorder, RecorderOptions, TurnEnded},
    store::{ArtifactStore, COPY_LIMIT, Made, MadeWhere},
    policy::useful_file,
    turnfiles::{BULK, CLOCK_SLACK_MS, FILE_LIMIT, changed_since, is_skipped},
};

/// Whether a path relative to `bots/` is one the artifact record keeps.
pub fn recordable(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(std::path::MAIN_SEPARATOR).collect();
    if parts.len() < 2 || !parts[0].starts_with("bot_") { return false; }
    let inside = &parts[1..];
    if inside.len() == 1 { return matches!(inside[0], "MEMORY.md" | "job.json"); }
    if matches!(inside[0], "groups" | "memory") { return inside.len() == 2 && inside[1].ends_with(".md"); }
    if !matches!(inside[0], "workspace" | "skills") { return false; }
    let rest = &inside[1..];
    let name = rest.last().copied().unwrap_or("");
    if name.is_empty() || name.ends_with('~')
        || [".swp", ".tmp", ".crdownload", ".part"].iter().any(|s| name.ends_with(s))
    {
        return false;
    }
    if inside[0] == "skills" && rest.len() < 2 { return false; }
    if rest[0] == ".opencode" {
        return rest.get(1) == Some(&"skills") && rest.len() > 3 && !rest.iter().any(|p| is_skipped(p));
    }
    !rest.iter().any(|p| is_skipped(p) || p.starts_with('.'))
}

fn wanted(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(std::path::MAIN_SEPARATOR).collect();
    !parts.iter().any(|p| is_skipped(p))
        && parts.iter().enumerate().all(|(i, p)| {
            !p.starts_with('.') || (*p == ".opencode" && matches!(parts.get(i + 1), None | Some(&"skills")))
        })
}

fn bot_folder(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(std::path::MAIN_SEPARATOR).collect();
    if !parts.first().is_some_and(|b| b.starts_with("bot_")) { return false; }
    match parts.get(1).copied() {
        None => true,
        Some("groups") => parts.len() == 2,
        Some("workspace" | "skills") => wanted(rel),
        _ => false,
    }
}

use kuvo_store::now_ms;

/// A bot's own files: its memory, job, group notes and skills. They're recorded however many
/// change at once and whatever their names.
fn own_file(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(std::path::MAIN_SEPARATOR).collect();
    parts.len() == 2 || matches!(parts.get(1), Some(&"groups" | &"memory" | &"skills")) || (parts.get(1) == Some(&"workspace") && parts.get(2) == Some(&".opencode"))
}

/// Whether a changed path relative to `bots/` is recorded: a bot's own file, or a useful one
/// in its workspace.
fn wanted_file(rel: &str) -> bool { recordable(rel) && (own_file(rel) || useful_file(rel)) }

/// A useful file a command made in a bot's workspace (its own files are looked at apart).
fn made_file(rel: &str) -> bool { recordable(rel) && !own_file(rel) && useful_file(rel) }

/// A folder of a bot's to look for what commands made in: not its group notes or skills.
fn made_folder(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split(std::path::MAIN_SEPARATOR).collect();
    bot_folder(rel) && !matches!(parts.get(1), Some(&"groups" | &"skills")) && !(parts.get(1) == Some(&"workspace") && parts.get(2) == Some(&".opencode"))
}

/// The most new files a burst holds on to: more at once are bulk however many a tool recorded.
const HELD: usize = 1000;
/// The most skill files of a bot looked at.
const SKILL_LIMIT: usize = 200;

/// The longest a burst waits to settle, so a file written without end can't hold it back.
const BURST_LIMIT: Duration = Duration::from_secs(10);

/// What changed in a bot's folder close together: recorded together once nothing has changed
/// for the settle time. When it closes, the new files no tool call recorded are bulk if there are
/// more than `BULK`, and then none of them are recorded; the bot's own files always are, and so
/// is a recorded output that was removed.
struct Burst {
    own: HashSet<PathBuf>,
    made: HashSet<PathBuf>,
    gone: HashSet<PathBuf>,
    bulk: bool,
    first: tokio::time::Instant,
    /// Counts its changes, so only the timer of the latest takes it.
    changes: u64,
    timer: Option<JoinHandle<()>>,
}

impl Burst {
    fn new() -> Self {
        Self {
            own: HashSet::new(), made: HashSet::new(), gone: HashSet::new(), bulk: false,
            first: tokio::time::Instant::now(), changes: 0, timer: None,
        }
    }

    fn add(&mut self, path: PathBuf, own: bool) {
        if own {
            self.own.insert(path);
        } else if !self.bulk {
            self.made.insert(path);
            if self.made.len() > HELD { self.make_bulk(); }
        }
    }

    fn make_bulk(&mut self) {
        self.bulk = true;
        self.made = HashSet::new();
    }

    fn absorb(&mut self, other: Burst) {
        self.first = self.first.min(other.first);
        if other.bulk { self.make_bulk(); }
        self.own.extend(other.own);
        self.gone.extend(other.gone);
        for path in other.made { self.add(path, false); }
    }

    fn holds(&self, path: &Path) -> bool { self.own.contains(path) || self.made.contains(path) || self.gone.contains(path) }
}

#[derive(Clone)]
pub struct BotFolders {
    store: ArtifactStore,
    recorder: Recorder,
    bots: PathBuf,
    settle: Duration,
    watching: Arc<AtomicBool>,
    looked_at: Arc<AtomicI64>,
    generation: Arc<AtomicU64>,
    bursts: Arc<Mutex<HashMap<String, Burst>>>,
    watch_task: Arc<Mutex<Option<JoinHandle<()>>>>,
}

impl BotFolders {
    pub fn new(store: ArtifactStore, recorder: Recorder, bots: PathBuf, settle: Duration) -> Self {
        Self {
            store, recorder, bots, settle,
            watching: Arc::new(AtomicBool::new(false)),
            looked_at: Arc::new(AtomicI64::new(0)),
            generation: Arc::new(AtomicU64::new(0)),
            bursts: Arc::new(Mutex::new(HashMap::new())),
            watch_task: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn start(&self, watch: Option<&WatchHub>) {
        let generation = self.generation.load(Ordering::SeqCst);
        self.looked_at.store(now_ms(), Ordering::SeqCst);
        for bot in self.list_bots() { self.baseline(&bot).await; }
        let Some(hub) = watch else { return };
        let Ok(mut sub) = hub.subscribe(self.bots.clone(), WatchOptions { recursive: true, create: false }).await else {
            self.watching.store(false, Ordering::SeqCst);
            return;
        };
        // (Stopped while it took them as they are: it doesn't watch after.)
        if generation != self.generation.load(Ordering::SeqCst) { return; }
        self.watching.store(true, Ordering::SeqCst);
        let this = self.clone();
        *self.watch_task.lock().unwrap() = Some(tokio::spawn(async move {
            while let Some(notice) = sub.recv().await {
                match notice {
                    Notice::Changed { paths } => for rel in paths { this.changed(this.bots.join(rel)); },
                    Notice::Rescan => this.missed().await,
                    Notice::Failed(_) => this.watching.store(false, Ordering::SeqCst),
                }
            }
        }));
    }

    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.watching.store(false, Ordering::SeqCst);
        if let Some(task) = self.watch_task.lock().unwrap().take() { task.abort(); }
        for (_, burst) in self.bursts.lock().unwrap().drain() { if let Some(timer) = burst.timer { timer.abort(); } }
    }

    pub async fn missed(&self) {
        let since = self.looked_at.swap(now_ms(), Ordering::SeqCst);
        let generation = self.generation.load(Ordering::SeqCst);
        // Each bot apart: one bot's copy doesn't make another's few files bulk.
        for bot in self.list_bots() {
            let own = self.own_changed(&bot, since).await;
            let made = self.made_changed(&bot, since).await;
            if generation != self.generation.load(Ordering::SeqCst) { return; }
            // As many as the scan's limit is already bulk: only the bot's own files are recorded.
            let bulk = made.len() >= FILE_LIMIT;
            for path in own.into_iter().chain(made.into_iter().filter(|_| !bulk)) {
                if !self.settling(&path) && !self.store.as_seen(&path.to_string_lossy()) { self.changed(path); }
            }
        }
    }

    pub fn changed(&self, path: PathBuf) {
        let Some((bot, inside)) = self.inside(&path) else { return };
        if inside == bot {
            let this = self.clone();
            tokio::spawn(async move { this.baseline(&bot).await; });
            return;
        }
        if !wanted_file(&inside) { return; }
        let own = own_file(&inside);
        // A recorded output removed is recorded as gone, however many others changed with it.
        let gone = !own && fs::symlink_metadata(&path).is_err()
            && self.store.at(&path.to_string_lossy()).is_some_and(|a| a.gone.is_none());
        let mut bursts = self.bursts.lock().unwrap();
        let burst = bursts.entry(bot.clone()).or_insert_with(Burst::new);
        if gone { burst.gone.insert(path); } else { burst.add(path, own); }
        if let Some(timer) = burst.timer.take() { timer.abort(); }
        burst.changes += 1;
        let (changes, wait) = (burst.changes, self.settle.min(BURST_LIMIT.saturating_sub(burst.first.elapsed())));
        let this = self.clone();
        burst.timer = Some(tokio::spawn(async move {
            tokio::time::sleep(wait).await;
            // Its own timer is this task: taken out with the burst, not stopped.
            let burst = {
                let mut bursts = this.bursts.lock().unwrap();
                if bursts.get(&bot).is_none_or(|burst| burst.changes != changes) { return; }
                bursts.remove(&bot)
            };
            let Some(burst) = burst else { return };
            this.record_burst(&bot, burst).await;
        }));
    }

    pub async fn turn_ended(&self, bot: &str, since_ms: i64, made: &(dyn Fn(&str) -> Made + Send + Sync)) {
        let mut burst = self.take_burst(bot).unwrap_or_else(Burst::new);
        let own = self.own_changed(bot, since_ms).await;
        let found = self.made_changed(bot, since_ms).await;
        if let Some(more) = self.take_burst(bot) { burst.absorb(more); }
        let bulk = found.len() >= FILE_LIMIT;
        for path in own {
            if !self.store.as_seen(&path.to_string_lossy()) { burst.add(path, true); }
        }
        for path in found { burst.add(path, false); }
        if bulk { burst.make_bulk(); }
        let paths = self.close(burst);
        if !paths.is_empty() { self.store.change_all(&paths, made("shell")).await; }
    }

    pub async fn flush(&self, bot: Option<&str>) {
        let bots: Vec<String> = self.bursts.lock().unwrap().keys()
            .filter(|b| bot.is_none_or(|want| want == b.as_str())).cloned().collect();
        for bot in bots {
            if let Some(burst) = self.take_burst(&bot) { self.record_burst(&bot, burst).await; }
        }
    }

    /// Take a bot's burst to record it now, so its timer doesn't.
    fn take_burst(&self, bot: &str) -> Option<Burst> {
        let mut burst = self.bursts.lock().unwrap().remove(bot)?;
        if let Some(timer) = burst.timer.take() { timer.abort(); }
        Some(burst)
    }

    fn settling(&self, path: &Path) -> bool { self.bursts.lock().unwrap().values().any(|burst| burst.holds(path)) }

    /// The bot a path is in, and the path relative to `bots/`.
    fn inside(&self, path: &Path) -> Option<(String, String)> {
        let (bots_str, path_str) = (self.bots.to_string_lossy(), path.to_string_lossy());
        let inside = strip_folder_prefix(&path_str, &bots_str)?;
        let bot = inside.split(std::path::MAIN_SEPARATOR).next().unwrap_or("").to_owned();
        Some((bot, inside.to_owned()))
    }

    async fn record_burst(&self, bot: &str, burst: Burst) {
        let paths = self.close(burst);
        if paths.is_empty() { return; }
        let made = self.recorder.made_in_folder(bot).map_or_else(
            || Made {
                via: "outside".into(),
                where_: MadeWhere { bot: Some(bot.to_owned()), ..Default::default() },
                ..Default::default()
            },
            |running| running("shell"),
        );
        self.store.change_all(&paths, made).await;
    }

    /// What a burst records when it closes: the bot's own files, recorded outputs that were
    /// removed, and the new files no tool call recorded unless there are more than `BULK`.
    fn close(&self, burst: Burst) -> Vec<String> {
        let Burst { own, mut made, gone, bulk, .. } = burst;
        let mut out: Vec<PathBuf> = own.into_iter().collect();
        made.extend(gone);
        let mut new = Vec::new();
        for path in made {
            let path_str = path.to_string_lossy().into_owned();
            match fs::metadata(&path) {
                Ok(meta) if meta.is_file() => if !bulk && !self.store.as_seen(&path_str) { new.push(path) },
                Ok(_) => {}
                Err(_) => if self.store.at(&path_str).is_some_and(|a| a.gone.is_none()) { out.push(path) },
            }
        }
        if new.len() <= BULK { out.extend(new); }
        out.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
    }

    /// Useful files a command made in a bot's folder since `since_ms` that aren't recorded as
    /// they are now, up to `FILE_LIMIT` (as many is bulk).
    async fn made_changed(&self, bot: &str, since_ms: i64) -> Vec<PathBuf> {
        let (b1, b2) = (bot.to_owned(), bot.to_owned());
        changed_since(
            &self.bots.join(bot),
            since_ms,
            move |inside| made_file(&format!("{b1}{}{inside}", std::path::MAIN_SEPARATOR)),
            move |inside| made_folder(&format!("{b2}{}{inside}", std::path::MAIN_SEPARATOR)),
            // (What a tool call recorded isn't counted as made by a command.)
            |path| !self.store.as_seen(&path.to_string_lossy()),
        ).await
    }

    /// A bot's own files (memory, job, group notes, skills) changed since `since_ms`, looked
    /// for in their places so however much else changed never hides them.
    async fn own_changed(&self, bot: &str, since_ms: i64) -> Vec<PathBuf> {
        let folder = self.bots.join(bot);
        let mut paths = vec![folder.join("MEMORY.md"), folder.join("job.json")];
        for own in ["groups", "memory"] {
            if let Ok(mut entries) = tokio::fs::read_dir(folder.join(own)).await {
                while let Ok(Some(entry)) = entries.next_entry().await { paths.push(entry.path()); }
            }
        }
        paths.extend(skill_files(&folder).await);
        let cutoff = since_ms.saturating_sub(CLOCK_SLACK_MS);
        let mut out = Vec::new();
        for path in paths {
            if !self.inside(&path).is_some_and(|(_, rel)| recordable(&rel) && own_file(&rel)) { continue; }
            if let Ok(meta) = tokio::fs::metadata(&path).await && meta.is_file()
                && meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|d| d.as_millis() as i64 >= cutoff)
            {
                out.push(path);
            }
        }
        out
    }

    fn list_bots(&self) -> Vec<String> {
        fs::read_dir(&self.bots).into_iter().flatten().flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with("bot_")).collect()
    }

    async fn baseline_file(&self, path: &Path, bot: &str) {
        let path_str = path.to_string_lossy().into_owned();
        if self.store.at(&path_str).is_some() { return; }
        if let Ok(meta) = tokio::fs::metadata(path).await && meta.is_file() && meta.len() <= COPY_LIMIT
            && let Ok(bytes) = tokio::fs::read(path).await
        {
            self.store.before(&path_str, bytes, Some(bot.to_owned()), None).await;
        }
    }

    async fn baseline(&self, bot: &str) {
        let folder = self.bots.join(bot);
        for name in ["MEMORY.md", "job.json"] { self.baseline_file(&folder.join(name), bot).await; }
        // (Its memory's details too, so a bad edit can be taken back.)
        if let Ok(mut entries) = tokio::fs::read_dir(folder.join("memory")).await {
            while let Ok(Some(entry)) = entries.next_entry().await {
                if entry.file_name().to_string_lossy().ends_with(".md") { self.baseline_file(&entry.path(), bot).await; }
            }
        }
        for path in skill_files(&folder).await { self.baseline_file(&path, bot).await; }
    }
}

/// The files of a bot's skills, up to `SKILL_LIMIT` entries looked at.
async fn skill_files(folder: &Path) -> Vec<PathBuf> {
    let (mut out, mut left, mut stack) = (Vec::new(), SKILL_LIMIT, vec![folder.join("workspace/.opencode/skills"), folder.join("skills")]);
    while let Some(at) = stack.pop() {
        let Ok(mut entries) = tokio::fs::read_dir(&at).await else { continue };
        while left > 0 && let Ok(Some(entry)) = entries.next_entry().await {
            left -= 1;
            if is_skipped(&entry.file_name().to_string_lossy()) { continue; }
            let Ok(ft) = entry.file_type().await else { continue };
            if ft.is_dir() { stack.push(entry.path()); } else if ft.is_file() { out.push(entry.path()); }
        }
    }
    out
}

/// Wire a `Recorder` + optional `BotFolders` together with turn-end project & bot scans,
/// matching `box/src/link/artifacts/record.ts`.
pub fn wire_record(
    store: ArtifactStore,
    bots: Option<PathBuf>,
    settle: Duration,
    options: RecorderOptions,
) -> (Recorder, Option<BotFolders>) {
    let recorder = Recorder::new(store.clone(), RecorderOptions { bots: bots.clone(), ..options });
    let folders = bots.as_ref().map(|b| BotFolders::new(store.clone(), recorder.clone(), b.clone(), settle));
    let (folders_h, store_h, bots_h) = (folders.clone(), store, bots);
    recorder.set_turn_ended(Arc::new(move |turn: TurnEnded| {
        let (folders, store, bots) = (folders_h.clone(), store_h.clone(), bots_h.clone());
        Box::pin(async move {
            let bot_fut = async {
                if let (Some(bot), Some(folders)) = (turn.bot.as_deref(), folders.as_ref()) {
                    folders.turn_ended(bot, turn.since_ms, turn.made.as_ref()).await;
                }
            };
            let project_fut = async {
                let Some(folder) = turn.folder.as_deref() else { return };
                let in_bots = bots.as_ref().is_some_and(|b| {
                    let s = b.to_string_lossy();
                    folder == s.as_ref() || strip_folder_prefix(folder, &s).is_some()
                });
                if in_bots { return; }
                // (What a tool call recorded this turn isn't counted as made by a command.)
                let paths = changed_since(Path::new(folder), turn.since_ms, useful_file, |_| true, |path| !store.as_seen(&path.to_string_lossy())).await;
                if !paths.is_empty() && paths.len() <= BULK {
                    let strings: Vec<String> = paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
                    store.change_all(&strings, (turn.made)("shell")).await;
                }
            };
            tokio::join!(bot_fut, project_fut);
        })
    }));
    (recorder, folders)
}
