//! Save home in the private object store. Git owns the only checkout,
//! including for plain folders, interrupted moves, Undo and Put Back.
mod compare;
mod repository;
mod write;
pub use repository::import;
pub(super) use repository::import_from;
#[cfg(test)]
mod tests;

use super::*;
use kuvo_store::files;
use sha2::{Digest, Sha256};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    #[default]
    Land,
    Undo,
    PutBack,
}
impl Action {
    fn name(self) -> &'static str {
        match self {
            Self::Land => "land",
            Self::Undo => "undo",
            Self::PutBack => "put-back",
        }
    }
}

#[derive(Default, Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub files: usize,
    pub commits: usize,
    pub uncommitted: bool,
    #[serde(default)]
    pub kept_index: bool,
    pub conflicts: Vec<String>,
    pub combined: Vec<String>,
    pub beside: Vec<String>,
    pub left: Vec<String>,
    #[serde(default)]
    pub staged: Vec<String>,
}

pub struct Landing {
    folder: PathBuf,
    cache: PathBuf,
    journal: PathBuf,
}

fn changed(name: &str) -> io::Error {
    io::Error::other(format!(
        "{name} changed while Kuvo was getting the files ready. Try again."
    ))
}

impl Landing {
    pub fn new(folder: &Path, cache: &Path, journal: &Path) -> Self {
        Self {
            folder: folder.to_owned(),
            cache: cache.to_owned(),
            journal: journal.to_owned(),
        }
    }
}

type Map = BTreeMap<String, File>;

#[derive(Serialize, Deserialize)]
struct Plan {
    project: String,
    action: Action,
    plain: bool,
    before: Trees,
    after: Trees,
    // Once present, the result is durable. A restart between the plan and
    // Done must not attempt to publish the observed trees as a new target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reverse: Option<Trees>,
    report: Report,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
pub(super) enum Phase {
    Prepared,
    Writing,
    Done,
}

#[derive(Serialize, Deserialize)]
pub(super) struct State {
    version: u8,
    pub action: Action,
    pub phase: Phase,
    #[serde(default)]
    pub at: u64,
    #[serde(default)]
    pub result: Resolution,
    #[serde(default)]
    pub notify: bool,
}
#[derive(Serialize, Deserialize, Default)]
pub(super) enum Resolution {
    #[default]
    Pending,
    Combining {
        started: bool,
    },
    Wait(String),
    Released,
    Accepted,
    Separate {
        folder: PathBuf,
        identity: String,
        ready: bool,
    },
}
impl Resolution {
    pub(super) fn complete(&self) -> bool {
        matches!(
            self,
            Self::Accepted | Self::Released | Self::Separate { ready: true, .. }
        )
    }
}
impl State {
    pub fn read(journal: &Path) -> io::Result<Option<Self>> {
        let state: Option<Self> = files::read_json(&journal.join("state.json"))?;
        if state.as_ref().is_some_and(|s| {
            s.version != 2
                || matches!(
                    s.result,
                    Resolution::Accepted | Resolution::Combining { .. }
                ) && s.phase != Phase::Done
        }) {
            return Err(damaged());
        }
        Ok(state)
    }
    pub fn write(&self, journal: &Path) -> io::Result<()> {
        files::write_atomic(&journal.join("state.json"), &serde_json::to_vec(self)?)
    }
}

/// File numbers and creation time survive remounts. A mount number does not.
pub(super) fn identity(folder: &Path) -> io::Result<String> {
    let mut key = Sha256::new();
    for path in [folder.to_owned(), folder.join(".git")] {
        if path != folder && !path.try_exists()? {
            break;
        }
        let m = fs::symlink_metadata(&path)?;
        if m.is_symlink() || (path == folder && !m.is_dir()) {
            return Err(changed("The folder"));
        }
        let id = kuvo_os::files::file_stamp(&path)?;
        key.update(id.file.to_le_bytes());
        key.update(id.created_ns.unwrap_or(id.device.into()).to_le_bytes());
        if m.is_file() {
            key.update(pack::digest_of(&path)?);
        }
    }
    Ok(hex::encode(key.finalize()))
}

impl Landing {
    fn git(&self, plain: bool) -> io::Result<Git<'_>> {
        if plain {
            Git::plain(&self.folder, &self.cache)
        } else {
            Git::scratch(&self.folder, &self.cache)
        }
    }
    fn state(&self) -> io::Result<Option<State>> {
        State::read(&self.journal)
    }
    fn record(&self, action: Action, phase: Phase) -> io::Result<()> {
        let at = self.state()?.map_or(0, |s| s.at);
        State {
            version: 2,
            action,
            phase,
            at,
            result: Resolution::Pending,
            notify: phase == Phase::Done && action != Action::Land,
        }
        .write(&self.journal)
    }
    pub(super) fn verify(&self, action: Action, identity: &str) -> io::Result<()> {
        self.checked(action, identity).map(drop)
    }
    fn save(&self, p: &Plan) -> io::Result<()> {
        files::write_atomic(
            &self.journal.join(format!("{}.json", p.action.name())),
            &serde_json::to_vec(p)?,
        )
    }
    fn plan(&self, action: Action) -> io::Result<Plan> {
        self.checked(action, &identity(&self.folder)?)
    }
    fn checked(&self, action: Action, expected: &str) -> io::Result<Plan> {
        let p: Plan = serde_json::from_reader(fs::File::open(
            self.journal.join(format!("{}.json", action.name())),
        )?)?;
        if p.action != action || p.project != expected {
            return Err(changed("The folder"));
        }
        for id in p
            .before
            .ids()
            .chain(p.after.ids())
            .chain(p.reverse.iter().flat_map(Trees::ids))
        {
            git::check_oid(id)?;
        }
        Ok(p)
    }
    pub fn report(&self) -> io::Result<Option<(Action, Report, bool)>> {
        let Some(state) = self.state()? else {
            return Ok(None);
        };
        Ok(Some((
            state.action,
            self.plan(state.action)?.report,
            state.phase == Phase::Done,
        )))
    }
    fn current(&self, git: &Git<'_>, snapshot: &Snapshot) -> io::Result<Trees> {
        if let Some(t) = &snapshot.git {
            // Keep even previously committed blobs independent of the user's GC.
            let pack = git.index_path()?.with_file_name("before");
            git.send(
                &Trees {
                    head: None,
                    ..t.clone()
                },
                None,
                &pack,
            )?;
            git.import(&pack)?;
            return Ok(t.clone());
        }
        let map = git.plain_map(&snapshot.files)?;
        let work = git.patch_tree(
            None,
            &map.into_iter().map(|(n, f)| (n, Some(f))).collect(),
            40,
        )?;
        Ok(Trees {
            head: None,
            branch: None,
            index: work.clone(),
            work,
        })
    }
    pub fn prepare(
        &self,
        base: &Snapshot,
        here: &Snapshot,
        away: &Snapshot,
        action: Action,
        _from: &str,
    ) -> io::Result<Report> {
        if action != Action::Land || self.state()?.is_some_and(|s| s.phase != Phase::Prepared) {
            return Err(damaged());
        }
        files::create_private_dirs(&self.journal)?;
        let plain = here.git.is_none();
        let git = self.git(plain)?;
        let before = self.current(&git, here)?;
        let mut left = here.left.clone();
        left.extend(base.left.iter().cloned());
        let (old, incoming) = match (&base.git, &away.git) {
            (None, None) if plain => (git.plain_map(&base.files)?, git.plain_map(&away.files)?),
            (Some(a), Some(c)) if !plain => (git.tree(&a.work)?, git.tree(&c.work)?),
            _ => return Err(damaged()),
        };
        let mut p = Plan {
            project: identity(&self.folder)?,
            plain,
            action,
            after: before.clone(),
            before,
            reverse: None,
            report: Report::default(),
        };
        let local = git.tree(&p.before.work)?;
        if let (Some(a), Some(c)) = (&base.git, &away.git) {
            self.repository(&git, &mut p, a, c, &local, &left)?;
        }
        self.compare(&git, &mut p, old, local, incoming, &left)?;
        self.save(&p)?;
        self.record(action, Phase::Prepared)?;
        Ok(p.report)
    }
    pub fn action(&self, action: Action) -> io::Result<Report> {
        self.recover()?;
        let state = self.state()?.ok_or_else(damaged)?;
        let last = self.plan(state.action)?;
        if state.phase != Phase::Done {
            return Err(changed("The project"));
        }
        if action == state.action {
            return Ok(last.report);
        }
        if !matches!(
            (state.action, action),
            (Action::Land | Action::PutBack, Action::Undo) | (Action::Undo, Action::PutBack)
        ) {
            return Err(damaged());
        }
        let now = capture(&self.folder, &self.cache, &Disk::default())?;
        let git = self.git(last.plain)?;
        let before = self.observed(&git, &now, &last.after.work)?;
        if before.branch != last.after.branch {
            return Err(io::Error::other("This folder is on another branch now."));
        }
        if before.head != last.after.head {
            return Err(io::Error::other(
                "You’ve committed since the changes came home.",
            ));
        }
        let reverse = last.reverse.as_ref().unwrap_or(&last.before);
        let mut after = before.clone();
        if !last.plain {
            if before.index == last.after.index && git.protected()?.is_empty() {
                after.index = reverse.index.clone();
                after.head = reverse.head.clone();
            } else if reverse.head != last.after.head {
                return Err(changed("The staged files"));
            }
        }
        let mut p = Plan {
            project: last.project,
            action,
            plain: last.plain,
            before,
            after,
            reverse: None,
            report: Report::default(),
        };
        let local = git.tree(&p.before.work)?;
        self.compare(
            &git,
            &mut p,
            git.tree(&last.after.work)?,
            local,
            git.tree(&reverse.work)?,
            &now.left,
        )?;
        self.check(&p, &git)?;
        self.save(&p)?;
        // Only switch away from the last success after all refusal checks.
        self.record(action, Phase::Writing)?;
        self.publish(p, &git, false)
    }

    /// The agent edits the live files. Only its named conflicts extend
    /// the result used by Undo. There is no file of answers to replay.
    pub fn combined(&self) -> io::Result<Report> {
        let state = self.state()?.ok_or_else(damaged)?;
        if state.action != Action::Land || state.phase != Phase::Done {
            return Err(damaged());
        }
        let mut p = self.plan(Action::Land)?;
        if p.report.conflicts.is_empty() {
            return Ok(p.report);
        }
        let git = self.git(p.plain)?;
        let snapshot = capture(&self.folder, &self.cache, &Disk::default())?;
        let now = self.current(&git, &snapshot)?;
        let files = git.tree(&now.work)?;
        let mut updates = BTreeMap::new();
        for name in &p.report.conflicts {
            if protected(&snapshot.left, name)
                || !files.contains_key(name) && unavailable(&self.folder, name)?
            {
                return Err(changed(name));
            }
            updates.insert(name.clone(), files.get(name).cloned());
        }
        p.after.work = git.patch_tree(Some(&p.after.work), &updates, p.after.work.len())?;
        p.report.combined.append(&mut p.report.conflicts);
        p.report.files += updates.len();
        self.save(&p)?;
        Ok(p.report)
    }
    pub fn retire(&self) -> io::Result<()> {
        self.recover()
    }
}
