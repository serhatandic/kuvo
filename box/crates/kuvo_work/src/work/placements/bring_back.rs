//! What was done to a project on another computer, brought back to the computer it came from on
//! a branch of its own: its commits there, and what's unsaved there as one commit more. The
//! project's own working files here are never touched (nothing is checked out), so this works
//! whatever state they're in. Kept in `<home>/box/bring-backs.json`: the last one per computer
//! and folder.
//!
//! The computer it came from asks for it (`POST kuvo/projects/bring-back`), pulls a pack of it
//! from the computer it's on, and tells that computer how it went, so the project's page there
//! says so.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, atomic::AtomicBool},
};

use kuvo_peers::{directory::ComputerKey, project_link::Unanswered};
use kuvo_wire::keys::decode_exact;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{
    PACK_WITHIN, FACTS_WITHIN, Placements, Pull, Running,
    model::{BringBack, BringCode, BringFailure, BringState, Placed, State},
    pack, project_shown, source,
};
use crate::work::projects::git;

mod manifest;

/// The feature of the bring-back routes.
pub const FEATURE: &str = "projects.bringBack";

/// Bring-backs kept: the latest ones, one per computer and folder.
const MOST_KEPT: usize = 50;

/// One bring-back here, with what it's of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    #[serde(flatten)]
    pub back: BringBack,
    /// The computer the project's on (its key), and its folder there.
    pub computer: String,
    pub directory: String,
    /// This computer's project it was brought into.
    #[serde(default)]
    pub source: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Kept {
    #[serde(default = "version")]
    pub format_version: u32,
    #[serde(default)]
    pub bring_backs: Vec<Record>,
}

fn version() -> u32 { 1 }

impl Default for Kept {
    fn default() -> Self { Self { format_version: version(), bring_backs: Vec::new() } }
}

fn file(home: &Path) -> PathBuf { home.join("box/bring-backs.json") }

/// What's being brought back, as the computer it's on keeps it until it's told how it went.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bringing {
    pub id: String,
    #[serde(flatten)]
    pub placed: Placed,
}

fn bring_id() -> String {
    let mut random = [0u8; 8];
    let _ = getrandom::fill(&mut random);
    format!("bb_{}", hex::encode(random))
}

/// A name a branch may have, from a computer's or a project's name.
fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let slug = slug.trim_end_matches('-').chars().take(40).collect::<String>();
    if slug.is_empty() { "project".into() } else { slug.trim_end_matches('-').to_owned() }
}

/// The branch the changes go on: `from-<computer>/<project>`, with a number after it where that's
/// taken. Where a branch is named `from-<computer>` itself, git can't have one under it, so it's
/// `from-<computer>-<project>`.
async fn free_branch(folder: &Path, computer: &str, project: &str) -> Result<String, String> {
    let (computer, project) = (slug(computer), slug(project));
    let parent = git(folder, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/from-{computer}")], &[]).await.is_some();
    let base = if parent { format!("from-{computer}-{project}") } else { format!("from-{computer}/{project}") };
    for n in 1..100 {
        let name = if n == 1 { base.clone() } else { format!("{base}-{n}") };
        // (Taken by a branch of that name, or by branches under it; git's own look-up also
        // catches one whose name differs only in case where the disk doesn't tell them apart.)
        let listed = git(folder, &["for-each-ref", "--count=1", "--format=%(refname)", &format!("refs/heads/{name}")], &[]).await
            .ok_or("Its branches couldn't be read.")?;
        let named = git(folder, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{name}")], &[]).await.is_some();
        if listed.is_empty() && !named { return Ok(name); }
    }
    Err("Every branch name for it is taken.".into())
}

fn failure(code: BringCode, message: impl Into<String>) -> BringFailure {
    BringFailure { code, message: message.into() }
}

#[derive(Debug, PartialEq, Eq)]
enum HistoryError {
    Unreadable,
    Newer,
}

impl Placements {
    fn brings(&self) -> Result<Kept, HistoryError> {
        let kept = match std::fs::read(file(&self.home)) {
            Ok(bytes) => serde_json::from_slice::<Kept>(&bytes).map_err(|_| HistoryError::Unreadable)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Kept::default()),
            Err(_) => return Err(HistoryError::Unreadable),
        };
        match kept.format_version {
            1 => Ok(kept),
            0 => Err(HistoryError::Unreadable),
            _ => Err(HistoryError::Newer),
        }
    }

    /// Changes the bring-back `id` (or adds `record` where there's none of its computer and
    /// folder), keeps it and tells the computer it's of. Serialised with the placements.
    fn keep_bring(&self, record: Record) {
        let Ok(_guard) = self.kept.lock() else { return };
        let Ok(mut kept) = self.brings() else { return };
        kept.bring_backs.retain(|each| each.back.id != record.back.id && !(each.computer == record.computer && each.directory == record.directory));
        kept.bring_backs.push(record);
        let extra = kept.bring_backs.len().saturating_sub(MOST_KEPT);
        kept.bring_backs.drain(..extra);
        if let Ok(bytes) = serde_json::to_vec_pretty(&kept) {
            let _ = std::fs::create_dir_all(self.home.join("box"));
            let _ = kuvo_store::files::write_atomic(&file(&self.home), &bytes);
        }
    }

    pub fn bring_back_record(&self, id: &str) -> Option<Record> {
        let _guard = self.kept.lock().ok()?;
        self.brings().ok()?.bring_backs.into_iter().find(|each| each.back.id == id)
    }

    /// The names a bring-back's words use here: the computer it's on, and this one.
    fn bring_names(&self, computer: &str) -> (String, String) {
        let titled = if self.settings.is_mac() { "This Mac" } else if cfg!(windows) { "This PC" } else { "This computer" };
        let there = self.link.get().and_then(|link| {
            let key = decode_exact::<32>(computer)?;
            link.reader().view().roster.member(&key).map(|member| member.name.clone())
        });
        (there.unwrap_or_else(|| "the other computer".into()), titled.into())
    }

    /// A bring-back as a client reads it.
    pub fn bring_told(&self, record: &Record) -> Value {
        let (here, from) = self.bring_names(&record.computer);
        let mut told = serde_json::to_value(&record.back).unwrap_or_default();
        told["shown"] = serde_json::to_value(project_shown::bring_back_shown(&record.back, project_shown::Names { here: &here, from: &from })).unwrap_or_default();
        told
    }

    /// Brings back what was done to this computer's project in `directory` on `computer`. A
    /// bring-back of it still under way is the one answered. An error: (status, why).
    pub fn bring_back(&self, computer: &str, directory: &str) -> Result<Record, (u16, String)> {
        let link = self.link.get().ok_or((503, "This computer is still starting: try again in a moment.".to_owned()))?;
        let view = link.reader().view();
        let here = view.roster.here.ok_or((503, "This computer is still starting: try again in a moment.".to_owned()))?;
        let key = decode_exact::<32>(computer).filter(|key| *key != here && view.roster.member(key).is_some())
            .ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        let kept = self.brings().map_err(|error| (409, match error {
            HistoryError::Newer => "A newer version of Kuvo saved the history of changes brought back here. Check for an update.",
            HistoryError::Unreadable => "Kuvo can’t read the history of changes brought back here. Check that bring-backs.json is readable and hasn’t been damaged.",
        }.to_owned()))?;
        let under_way = kept.bring_backs.into_iter()
            .find(|each| each.computer == computer && each.directory == directory && matches!(each.back.state, BringState::Fetching | BringState::Applying));
        if let Some(record) = under_way.filter(|each| self.running.lock().is_ok_and(|running| running.contains_key(&each.back.id))) {
            return Ok(record);
        }
        let record = Record {
            back: BringBack { id: bring_id(), state: BringState::Fetching, branch: None, commits: 0, files: 0, error: None },
            computer: computer.to_owned(),
            directory: directory.to_owned(),
            source: None,
        };
        self.keep_bring(record.clone());
        let (placements, id) = (self.clone(), record.back.id.clone());
        let task = tokio::spawn(async move {
            let mut record = record;
            let ended = placements.bring(key, &mut record).await;
            if let Err(error) = ended {
                record.back.state = BringState::Failed;
                record.back.error = Some(error);
            }
            placements.bring_said(key, &record);
            if let Ok(mut running) = placements.running.lock() { running.remove(&record.back.id); }
        });
        if let Ok(mut running) = self.running.lock() {
            running.insert(id.clone(), Running { abort: task.abort_handle(), applying: false, cancel: Arc::new(AtomicBool::new(false)), writing: Arc::new(AtomicBool::new(false)), again: false });
        }
        Ok(self.bring_back_record(&id).unwrap_or_else(|| fresh_record(computer, directory, id)))
    }

    /// The computer the project placed here in `directory` came from (its key).
    pub(super) fn whose(&self, directory: &str) -> Option<String> {
        self.all().into_iter().find(|p| p.directory.as_deref() == Some(directory)).map(|p| p.from)
    }

    /// `POST kuvo/projects/bring-back` on any of the person's computers: run on the one the
    /// project came from, asked through the relay where that isn't this one.
    pub async fn bring_back_anywhere(&self, computer: &str, directory: &str) -> Result<Value, (u16, String)> {
        let starting = || (503, "This computer is still starting: try again in a moment.".to_owned());
        let unanswered = |unanswered: Unanswered| match unanswered {
            Unanswered::Away | Unanswered::Unknown => (503, "That computer isn't answering.".to_owned()),
            Unanswered::Older => (409, "That computer needs a newer version of Kuvo.".to_owned()),
            Unanswered::Refused(why) => (409, why),
        };
        let link = self.link.get().cloned().ok_or_else(starting)?;
        let here = link.reader().view().roster.here.ok_or_else(starting)?;
        let key = decode_exact::<32>(computer).filter(|key| *key == here || link.reader().view().roster.member(key).is_some())
            .ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        let from = if key == here {
            self.whose(directory)
        } else {
            // (One on standby is woken for it, here and where the project came from.)
            link.wake_for(&key).await;
            let asked = link.ask(key, json!({"whose": {"directory": directory}}), FACTS_WITHIN).await.map_err(unanswered)?;
            asked["from"].as_str().map(str::to_owned)
        };
        let from = from.ok_or((404, "There's no such project there.".to_owned()))?;
        if from == kuvo_wire::keys::encode(&here) {
            let record = self.bring_back(computer, directory)?;
            return Ok(self.bring_told(&record));
        }
        let source = decode_exact::<32>(&from).ok_or((404, "There's no such computer in this setup.".to_owned()))?;
        link.wake_for(&source).await;
        let asked = json!({"bringBackFor": {"computer": computer, "directory": directory}});
        let answer = link.ask(source, asked, FACTS_WITHIN).await.map_err(unanswered)?;
        Ok(answer["bringBack"].clone())
    }

    /// Keeps `record` and tells the computer it's of (as it goes on: never waited for).
    fn bring_said(&self, key: ComputerKey, record: &Record) {
        self.keep_bring(record.clone());
        let Some(link) = self.link.get().cloned() else { return };
        let told = json!({"brought": {"directory": record.directory, "bringBack": record.back}});
        tokio::spawn(async move { let _ = link.ask(key, told, FACTS_WITHIN).await; });
    }

    async fn bring(&self, key: ComputerKey, record: &mut Record) -> Result<(), BringFailure> {
        let link = self.link.get().cloned().ok_or_else(|| failure(BringCode::ComputerAway, "Not connected to your other computers."))?;
        link.wake_for(&key).await;
        let asked = json!({"bringBack": {"directory": record.directory, "id": record.back.id}});
        let answer = link.ask(key, asked, PACK_WITHIN).await.map_err(|unanswered| match unanswered {
            Unanswered::Away | Unanswered::Unknown => failure(BringCode::ComputerAway, "It isn't answering."),
            Unanswered::Older => failure(BringCode::CopyFailed, "It needs a newer version of Kuvo."),
            Unanswered::Refused(why) => failure(BringCode::CopyFailed, why),
        })?;
        let answer = &answer["bringBack"];
        if answer["git"] == false {
            return Err(failure(BringCode::NotARepository, "It isn't a Git repository there."));
        }
        let source = answer["source"].as_str().ok_or_else(|| failure(BringCode::CopyFailed, "Its answer named no project."))?.to_owned();
        let base = answer["base"].as_str().map(str::to_owned);
        let name = answer["name"].as_str().unwrap_or("project").to_owned();
        record.source = Some(source.clone());
        let (folder, _) = source::listed(&self.home, &source).ok_or_else(|| failure(BringCode::CopyFailed, "This computer has no such project any more."))?;
        if git(&folder, &["rev-parse", "--git-dir"], &[]).await.is_none() {
            return Err(failure(BringCode::NotARepository, "The project here isn't a Git repository."));
        }
        let staging = self.home.join("box/bring-backs").join(&record.back.id);
        let budget = pack::Budget::returning(&self.home).map_err(|error| failure(BringCode::CopyFailed, error.to_string()))?;
        let built = pack::Built::offered(&answer["pack"], budget).map_err(|error| failure(BringCode::CopyFailed, error.to_string()))?;
        let pulled = self.pull_into(&link, key, &staging, &built, budget, |_, _| {}).await;
        if pulled.is_err() { let _ = tokio::fs::remove_dir_all(&staging).await; }
        let part = pulled.map_err(|pull| match pull {
            Pull::Away => failure(BringCode::ComputerAway, "It stopped answering."),
            Pull::Gone => failure(BringCode::CopyFailed, "The changes came damaged."),
            Pull::Failed(why) => failure(BringCode::CopyFailed, why),
        })?;
        record.back.state = BringState::Applying;
        self.bring_said(key, record);
        let (there, _) = self.bring_names(&record.computer);
        let made = onto_branch(&part, &staging, &folder, base.as_deref(), &there, &name).await;
        let _ = tokio::fs::remove_dir_all(&staging).await;
        let made = made?;
        record.back.state = BringState::Done;
        record.back.branch = Some(made.branch);
        record.back.commits = made.commits;
        record.back.files = made.files;
        record.back.error = None;
        Ok(())
    }

    /// Asked by the computer `from` a project here came from: a pack of what was done to it here
    /// since it was placed, for it to bring back.
    pub(super) async fn bring_asked(&self, from: &str, ask: &Value) -> Result<Value, String> {
        let directory = ask["directory"].as_str().ok_or("Name the folder.")?;
        let id = ask["id"].as_str().ok_or("Name the bring-back.")?;
        let placement = self.all().into_iter()
            .find(|p| p.from == from && p.directory.as_deref() == Some(directory))
            .ok_or("There's no such project here.")?;
        if placement.state != State::Ready { return Err("It isn't ready here yet.".into()); }
        let folder = PathBuf::from(directory);
        if !folder.join(".git").exists() {
            return Ok(json!({"bringBack": {"git": false}}));
        }
        let head = git(&folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let (files, _) = pack::here(&folder, true).await?;
        let base = placement.placed.as_ref().and_then(|placed| placed.head.clone());
        let built = pack::build_return(&self.home, directory, from, &pack::Ask { have: base.clone(), ..Default::default() }).await?;
        let snapshot = Bringing { id: id.to_owned(), placed: Placed { head, files, ..Placed::default() } };
        self.update(&placement.id, |p| p.bringing = Some(snapshot));
        Ok(json!({"bringBack": {"git": true, "source": placement.source, "pack": built, "base": base, "name": placement.name}}))
    }

    /// Told by the computer `from` how bringing a project here back went.
    pub(super) fn brought(&self, from: &str, told: &Value) -> Result<Value, String> {
        let directory = told["directory"].as_str().ok_or("Name the folder.")?;
        let back: BringBack = serde_json::from_value(told["bringBack"].clone()).map_err(|_| "That isn't a bring-back.")?;
        let placement = self.all().into_iter()
            .find(|p| p.from == from && p.directory.as_deref() == Some(directory))
            .ok_or("There's no such project here.")?;
        self.update(&placement.id, |p| {
            if back.state == BringState::Done && let Some(bringing) = p.bringing.take_if(|bringing| bringing.id == back.id) {
                p.brought = Some(bringing.placed);
            }
            p.bring_back = Some(back);
        });
        Ok(json!({}))
    }

    /// Whether what's here now is what was last brought back.
    pub(super) async fn brought_current(&self, placement: &super::Placement) -> bool {
        let (Some(brought), Some(folder)) = (&placement.brought, placement.directory.as_deref()) else { return false };
        let folder = Path::new(folder);
        let head = git(folder, &["rev-parse", "--verify", "--quiet", "HEAD"], &[]).await;
        let Ok((files, _)) = pack::here(folder, folder.join(".git").exists()).await else { return false };
        head == brought.head && files == brought.files
    }

    /// The last bring-back of `placement`, as its page tells it.
    pub(super) fn placement_bring_told(&self, placement: &super::Placement) -> Value {
        let Some(back) = &placement.bring_back else { return Value::Null };
        let (here, from) = self.names(placement);
        let mut told = serde_json::to_value(back).unwrap_or_default();
        told["shown"] = serde_json::to_value(project_shown::bring_back_shown(back, project_shown::Names { here: &here, from: &from })).unwrap_or_default();
        told
    }
}

fn fresh_record(computer: &str, directory: &str, id: String) -> Record {
    Record {
        back: BringBack { id, state: BringState::Fetching, branch: None, commits: 0, files: 0, error: None },
        computer: computer.to_owned(),
        directory: directory.to_owned(),
        source: None,
    }
}

/// What [`onto_branch`] made.
pub struct Made {
    pub branch: String,
    pub commits: u64,
    pub files: u64,
}

/// Puts the pack at `pack` on a new branch of the repository in `folder`: its commits, then its
/// working files as one commit on top. `base`: the commit it was placed at. Nothing in `folder`'s
/// working files or index changes.
pub async fn onto_branch(pack: &Path, staging: &Path, folder: &Path, base: Option<&str>, computer: &str, project: &str) -> Result<Made, BringFailure> {
    let copy_failed = |why: String| failure(BringCode::CopyFailed, why);
    let unpacked = staging.join("unpacked");
    let (pack_, unpacked_) = (pack.to_owned(), unpacked.clone());
    let cancel = AtomicBool::new(false);
    let (manifest, mut changed) = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&unpacked_)?;
        let budget = pack::Budget::returning(&unpacked_)?;
        pack::unpacking(&pack_, &unpacked_, &cancel, budget)?;
        manifest::read(&unpacked_)
    }).await
        .map_err(|error| copy_failed(error.to_string()))?.map_err(|error| copy_failed(error.to_string()))?;
    if !manifest.git { return Err(failure(BringCode::NotARepository, "It isn't a Git repository there.")); }
    let head = manifest.head.clone().ok_or_else(|| copy_failed("It has no commit there.".into()))?;
    if manifest.bundle {
        let bundle = unpacked.join("bundle").to_string_lossy().into_owned();
        pack::git_long(folder, &["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", "--no-write-fetch-head", &bundle, "HEAD"]).await.map_err(copy_failed)?;
    }
    if git(folder, &["cat-file", "-e", &format!("{head}^{{commit}}")], &[]).await.is_none() {
        return Err(copy_failed("Its commits aren't all here.".into()));
    }
    // What's unsaved there: one commit on top, made in an index of its own.
    let mut tip = head.clone();
    if changed.peek().is_some() {
        let index = staging.join("index").to_string_lossy().into_owned();
        let env = [("GIT_INDEX_FILE", index.as_str())];
        let run = |args: Vec<String>| {
            let env = env;
            async move {
                let args: Vec<&str> = args.iter().map(String::as_str).collect();
                let output = kuvo_services::git::safe::run(folder, &args, kuvo_services::git::safe::Intent::Own, &env, std::time::Duration::from_secs(300)).await?;
                if output.status.success() { Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned()) } else { Err(String::from_utf8_lossy(&output.stderr).trim().lines().last().unwrap_or("git failed").to_owned()) }
            }
        };
        run(vec!["read-tree".into(), head.clone()]).await.map_err(copy_failed)?;
        for change in changed {
            let (path, entry) = change.map_err(|error| copy_failed(error.to_string()))?;
            if entry.digest == pack::DELETED {
                run(vec!["update-index".into(), "--force-remove".into(), "--".into(), path.clone()]).await.map_err(copy_failed)?;
            } else if entry.sent {
                let at = unpacked.join("files").join(&path).to_string_lossy().into_owned();
                let blob = run(vec!["hash-object".into(), "-w".into(), "--no-filters".into(), "--".into(), at]).await.map_err(copy_failed)?;
                let mode = if entry.exec { "100755" } else { "100644" };
                run(vec!["update-index".into(), "--add".into(), "--cacheinfo".into(), format!("{mode},{blob},{path}")]).await.map_err(copy_failed)?;
            }
        }
        let tree = run(vec!["write-tree".into()]).await.map_err(copy_failed)?;
        let message = format!("Unsaved changes on {computer}");
        let named = git(folder, &["config", "user.email"], &[]).await.is_some_and(|email| !email.is_empty());
        let identity = [("GIT_AUTHOR_NAME", "Kuvo"), ("GIT_AUTHOR_EMAIL", "kuvo@localhost"), ("GIT_COMMITTER_NAME", "Kuvo"), ("GIT_COMMITTER_EMAIL", "kuvo@localhost")];
        let identity: &[(&str, &str)] = if named { &[] } else { &identity };
        let made = git(folder, &["commit-tree", &tree, "-p", &head, "-m", &message], identity).await;
        tip = made.ok_or_else(|| copy_failed("git couldn't make the commit of what's unsaved.".into()))?;
    }
    let branch = free_branch(folder, computer, project).await.map_err(copy_failed)?;
    pack::git_long(folder, &["branch", &branch, &tip]).await.map_err(copy_failed)?;
    let commits = match base {
        Some(base) => git(folder, &["rev-list", "--count", &format!("{base}..{head}")], &[]).await.and_then(|n| n.parse().ok()).unwrap_or(0),
        None => git(folder, &["rev-list", "--count", &head], &[]).await.and_then(|n| n.parse().ok()).unwrap_or(0),
    };
    let files = match base {
        Some(base) => git(folder, &["diff", "--name-only", "-z", "--no-renames", base, &tip], &[]).await,
        None => git(folder, &["ls-tree", "-r", "-z", "--name-only", &tip], &[]).await,
    }.map_or(0, |said| said.split('\0').filter(|path| !path.is_empty()).count() as u64);
    Ok(Made { branch, commits, files })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_bring_back_history_survives_a_local_update() {
        let home = tempfile::tempdir().unwrap();
        let here = Placements::new(home.path(), super::super::WorkSettings::new(home.path(), &home.path().join("account"), false));
        std::fs::create_dir_all(home.path().join("box")).unwrap();
        let newer = r#"{"formatVersion":2,"newer":[1,2]}"#;
        std::fs::write(file(home.path()), newer).unwrap();
        here.keep_bring(fresh_record("computer", "/project", "bb_test".into()));
        assert_eq!(std::fs::read_to_string(file(home.path())).unwrap(), newer);
        assert_eq!(here.brings().unwrap_err(), HistoryError::Newer);
        std::fs::write(file(home.path()), "{").unwrap();
        assert_eq!(here.brings().unwrap_err(), HistoryError::Unreadable);
        here.keep_bring(fresh_record("computer", "/project", "bb_test".into()));
        assert_eq!(std::fs::read_to_string(file(home.path())).unwrap(), "{");
    }

    #[test]
    fn a_branch_is_named_for_the_computer_and_the_project() {
        assert_eq!(slug("Serhat's Mac mini"), "serhat-s-mac-mini");
        assert_eq!(slug("../../x"), "x");
        assert_eq!(slug("ü"), "project");
    }

    async fn repo(folder: &Path) {
        std::fs::create_dir_all(folder).unwrap();
        for args in [vec!["init", "-q", "-b", "main"], vec!["config", "user.email", "t@t"], vec!["config", "user.name", "T"]] {
            assert!(std::process::Command::new("git").args(&args).current_dir(folder).status().unwrap().success());
        }
    }

    fn commit(folder: &Path, file: &str, words: &str) {
        std::fs::write(folder.join(file), words).unwrap();
        for args in [vec!["add", "-A"], vec!["commit", "-q", "-m", file]] {
            assert!(std::process::Command::new("git").args(&args).current_dir(folder).status().unwrap().success());
        }
    }

    fn said(folder: &Path, args: &[&str]) -> String {
        String::from_utf8(std::process::Command::new("git").args(args).current_dir(folder).output().unwrap().stdout).unwrap().trim().to_owned()
    }

    /// A branch already named for the computer (`from-mini`) leaves no room for one under it: the
    /// changes still come back, on `from-mini-website`, and that branch is left as it was.
    #[tokio::test]
    async fn a_branch_named_for_the_computer_doesnt_stop_a_bring_back() {
        let test = tempfile::tempdir().unwrap();
        let (mac, there, home) = (test.path().join("mac"), test.path().join("there"), test.path().join("home"));
        repo(&mac).await;
        commit(&mac, "README.md", "one\n");
        let base = said(&mac, &["rev-parse", "HEAD"]);
        assert!(std::process::Command::new("git").args(["branch", "from-mini"]).current_dir(&mac).status().unwrap().success());
        assert!(std::process::Command::new("git").args(["clone", "-q", mac.to_str().unwrap(), there.to_str().unwrap()]).status().unwrap().success());
        for args in [vec!["config", "user.email", "t@t"], vec!["config", "user.name", "T"]] {
            std::process::Command::new("git").args(&args).current_dir(&there).status().unwrap();
        }
        commit(&there, "lib.rs", "fn main() {}\n");
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = json!({"version": 1, "projects": [{"directory": there.to_string_lossy(), "name": "website"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let built = pack::build_return(&home, there.to_str().unwrap(), "mac", &pack::Ask { have: Some(base.clone()), ..Default::default() }).await.unwrap();
        let path = pack::pack_path(&home, &built.id);
        for (n, branch) in [(1, "from-mini-website"), (2, "from-mini-website-2")] {
            let made = onto_branch(&path, &test.path().join(format!("staging{n}")), &mac, Some(&base), "Mini", "website").await.unwrap();
            assert_eq!(made.branch, branch);
        }
        assert_eq!(said(&mac, &["show", "from-mini-website:lib.rs"]), "fn main() {}");
        assert_eq!(said(&mac, &["rev-parse", "from-mini"]), base);
    }

    /// The computer it came from has unsaved work of its own: it stays as it is, and the changes
    /// made on the other computer (a commit, and an unsaved edit and a new file) are on a new
    /// branch named for it, twice over without one taking the other's name.
    #[tokio::test]
    async fn changes_go_on_a_new_branch_and_the_working_files_here_stay_as_they_are() {
        let test = tempfile::tempdir().unwrap();
        let (mac, there, home) = (test.path().join("mac"), test.path().join("there"), test.path().join("home"));
        repo(&mac).await;
        commit(&mac, "README.md", "one\n");
        let base = said(&mac, &["rev-parse", "HEAD"]);
        assert!(std::process::Command::new("git").args(["clone", "-q", mac.to_str().unwrap(), there.to_str().unwrap()]).status().unwrap().success());
        for args in [vec!["config", "user.email", "t@t"], vec!["config", "user.name", "T"]] {
            std::process::Command::new("git").args(&args).current_dir(&there).status().unwrap();
        }
        commit(&there, "lib.rs", "fn main() {}\n");
        std::fs::write(there.join("README.md"), "one\ntwo\n").unwrap();
        std::fs::write(there.join("new.txt"), "new\n").unwrap();
        // (Its own unsaved edit, here.)
        std::fs::write(mac.join("README.md"), "mine\n").unwrap();
        std::fs::create_dir_all(home.join("box")).unwrap();
        let projects = json!({"version": 1, "projects": [{"directory": there.to_string_lossy(), "name": "website"}]});
        std::fs::write(home.join("box/projects.json"), serde_json::to_vec(&projects).unwrap()).unwrap();
        let built = pack::build_return(&home, there.to_str().unwrap(), "mac", &pack::Ask { have: Some(base.clone()), ..Default::default() }).await.unwrap();
        let path = pack::pack_path(&home, &built.id);
        for (n, branch) in [(1, "from-mini/website"), (2, "from-mini/website-2")] {
            let staging = test.path().join(format!("staging{n}"));
            let made = onto_branch(&path, &staging, &mac, Some(&base), "Mini", "website").await.unwrap();
            assert_eq!((made.branch.as_str(), made.commits, made.files), (branch, 1, 3));
        }
        assert_eq!(said(&mac, &["show", "from-mini/website:README.md"]), "one\ntwo");
        assert_eq!(said(&mac, &["show", "from-mini/website:new.txt"]), "new");
        assert_eq!(said(&mac, &["show", "from-mini/website~1:lib.rs"]), "fn main() {}");
        assert_eq!(said(&mac, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
        assert_eq!(std::fs::read_to_string(mac.join("README.md")).unwrap(), "mine\n");
        assert_eq!(said(&mac, &["status", "--porcelain"]), "M README.md");
    }
}
