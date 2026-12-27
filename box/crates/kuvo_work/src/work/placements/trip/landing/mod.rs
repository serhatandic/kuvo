//! Plan the whole landing before changing home. A plan refers to immutable
//! contents by digest. Its small state record advances separately, so recovery
//! never depends on how far a loop through the files got.
//! The caller serializes by project, recovers before starting a new
//! attempt and invalidates superseded Undo. Keep unlanded work until it
//! lands or is deleted, base contents up to 90 days while away, separate
//! commits for 30 days and Undo for seven. Call retire before discarding
//! any journal, including a superseded one. A failure means keep it.
mod compare;
mod proof;
mod retire;
use proof::{Attempt, Change, FileProof, Project};

fn excluded(paths: &BTreeSet<String>, name: &str) -> bool {
    Path::new(name)
        .ancestors()
        .any(|p| p.to_str().is_some_and(|s| paths.contains(s)))
}

mod repository;
pub use repository::import;
#[cfg(test)]
mod tests;
mod write;

use super::super::live;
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Edit {
    before: Option<File>,
    after: Option<File>,
    bits: u16,
}
#[derive(Debug, Serialize, Deserialize)]
struct Conflict {
    base: Option<File>,
    home: Option<File>,
    away: Option<File>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Repository {
    branch: Option<String>,
    from: Option<String>,
    to: Option<String>,
    index: String,
    next: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Plan {
    project: Project,
    #[serde(skip)]
    reserved: BTreeSet<String>,
    version: u8,
    action: Action,
    edits: BTreeMap<String, Edit>,
    conflicts: BTreeMap<String, Conflict>,
    repo: Option<Repository>,
    report: Report,
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
enum Phase {
    Prepared,
    Writing,
    RollingBack,
    Done,
}

#[derive(Serialize, Deserialize)]
struct State {
    version: u8,
    action: Action,
    phase: Phase,
}

pub struct Landing {
    folder: PathBuf,
    cache: PathBuf,
    journal: PathBuf,
}

type Step<'a> = dyn FnMut() -> io::Result<()> + 'a;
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

    fn dir(&self, action: Action) -> PathBuf {
        self.journal.join(action.name())
    }
    fn state(&self) -> io::Result<Option<State>> {
        let Some(bytes) = files::read(&self.journal.join("state.json"))? else {
            return Ok(None);
        };
        let state: State = serde_json::from_slice(&bytes)?;
        if state.version != 1 {
            return Err(damaged());
        }
        Ok(Some(state))
    }
    fn record(&self, action: Action, phase: Phase) -> io::Result<()> {
        files::write_atomic(
            &self.journal.join("state.json"),
            &serde_json::to_vec(&State {
                version: 1,
                action,
                phase,
            })?,
        )
    }
    fn plan(&self, action: Action) -> io::Result<Plan> {
        let dir = self.dir(action);
        let mut plan: Plan = serde_json::from_reader(fs::File::open(dir.join("plan.json"))?)?;
        if plan.version != 2
            || action != plan.action
            || !plan
                .edits
                .keys()
                .chain(plan.conflicts.keys())
                .all(|name| valid(name))
        {
            return Err(damaged());
        }
        if let Some(bytes) = files::read(&dir.join("resolved.json"))? {
            let answers: BTreeMap<String, File> = serde_json::from_slice(&bytes)?;
            if answers.len() != plan.conflicts.len() {
                return Err(damaged());
            }
            for (name, file) in answers {
                let old = plan.conflicts.remove(&name).ok_or_else(damaged)?;
                plan.edits.insert(
                    name.clone(),
                    Edit {
                        bits: self.permissions(&name, &file)?,
                        before: old.home,
                        after: Some(file),
                    },
                );
                plan.report.combined.push(name);
            }
            plan.report.conflicts.clear();
            plan.report.files = plan.edits.len();
        }
        Ok(plan)
    }

    fn save(&self, plan: &Plan, step: &mut Step<'_>) -> io::Result<()> {
        let dir = self.dir(plan.action);
        files::create_private_dirs(&dir)?;
        files::write_atomic(&dir.join("plan.json"), &serde_json::to_vec(plan)?)?;
        step()?;
        self.record(plan.action, Phase::Prepared)?;
        step()
    }
    fn permissions(&self, name: &str, default: &File) -> io::Result<u16> {
        match fs::symlink_metadata(self.folder.join(name)) {
            Ok(info) if info.is_file() => Ok(kuvo_os::files::permission_bits(&info)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(if default.mode == "100755" {
                0o755
            } else {
                0o644
            }),
            _ => Err(changed(name)),
        }
    }

    fn content(&self, file: &File) -> io::Result<PathBuf> {
        if !pack::valid_id(&file.digest) {
            return Err(damaged());
        }
        Ok(self.journal.join("contents").join(&file.digest))
    }
    fn keep(&self, bytes: &[u8], mode: &str) -> io::Result<File> {
        let file = File {
            digest: hex::encode(Sha256::digest(bytes)),
            mode: mode.into(),
        };
        let path = self.content(&file)?;
        if !path.try_exists()? {
            files::write_atomic(&path, bytes)?;
        }
        Ok(file)
    }
    fn bytes(&self, file: &File) -> io::Result<Vec<u8>> {
        let bytes = fs::read(self.content(file)?)?;
        if hex::encode(Sha256::digest(&bytes)) != file.digest {
            return Err(damaged());
        }
        Ok(bytes)
    }

    pub fn prepare(
        &self,
        base: &Snapshot,
        here: &Snapshot,
        away: &Snapshot,
        action: Action,
        place: &str,
    ) -> io::Result<Report> {
        self.plan_landing(base, here, away, action, place, &mut || Ok(()))
    }

    fn plan_landing(
        &self,
        base: &Snapshot,
        here: &Snapshot,
        away: &Snapshot,
        action: Action,
        place: &str,
        step: &mut Step<'_>,
    ) -> io::Result<Report> {
        if action != Action::Land {
            return Err(damaged());
        }
        if let Some(state) = self.state()? {
            if state.phase == Phase::Done {
                return Ok(self.plan(state.action)?.report);
            }
            if state.phase != Phase::Prepared || state.action != Action::Land {
                return Err(changed("The project"));
            }
            let previous = self.plan(state.action)?;
            previous.project.check(&self.folder)?;
            files::remove_file_synced(&self.dir(action).join("resolved.json"))?;
        }
        files::create_private_dirs(&self.journal.join("contents"))?;
        let mut plan = Plan {
            version: 2,
            project: Project::read(&self.folder)?,
            action,
            ..Default::default()
        };
        let mut protected = here.left.clone();
        protected.extend(base.left.iter().cloned());
        protected.extend(away.left.iter().cloned());
        let (before, local, incoming) = match (&base.git, &here.git, &away.git) {
            (Some(a), Some(b), Some(c)) => {
                let git = Git::scratch(&self.folder, &self.cache)?;
                let tracked = git.tree(&b.index)?;
                // A new tracked template must never cause an existing private,
                // untracked file to be read, overwritten or staged.
                for name in git.tree(&c.index)?.keys().chain(git.tree(&c.work)?.keys()) {
                    if private(name)
                        && !tracked.contains_key(name)
                        && !matches!(fs::symlink_metadata(self.folder.join(name)), Err(e) if e.kind()==io::ErrorKind::NotFound)
                    {
                        protected.insert(name.clone());
                    }
                }
                let incoming = git.tree(&c.work)?;
                let local = git.tree(&b.work)?;
                let original = git.tree(&a.work)?;
                for name in original.keys().chain(incoming.keys()) {
                    if original.get(name) != incoming.get(name)
                        && ([original.get(name), local.get(name), incoming.get(name)]
                            .into_iter()
                            .flatten()
                            .any(|f| f.mode == "120000")
                            || !self.eligible(name)?)
                    {
                        protected.insert(name.clone());
                    }
                }
                plan.repo = Some(self.repository(&git, a, b, c, &protected, &mut plan.report)?);
                (original, local, incoming)
            }
            (None, None, None) => (base.files.clone(), here.files.clone(), away.files.clone()),
            _ => return Err(changed("The project")),
        };
        let names = before
            .keys()
            .chain(incoming.keys())
            .collect::<BTreeSet<_>>();
        for name in local
            .keys()
            .chain(incoming.keys())
            .chain(before.keys())
            .chain(protected.iter())
        {
            for part in Path::new(name).ancestors() {
                if let Some(part) = part.to_str() {
                    plan.reserved
                        .insert(part.nfc().collect::<String>().to_lowercase());
                }
            }
        }
        for name in names {
            let (a, b, c) = (before.get(name), local.get(name), incoming.get(name));
            if a == c || b == c {
                continue;
            }
            if a.zip(c)
                .is_some_and(|(a, c)| a.mode != c.mode && a.digest == c.digest)
                || excluded(&protected, name)
                || !self.eligible(name)?
                || [a, b, c].into_iter().flatten().any(|f| f.mode == "120000")
            {
                plan.report.left.push(name.clone());
                continue;
            }
            self.compare(&mut plan, name, [a, b, c], place, here.git.is_some())?;
        }
        plan.report.files = plan.edits.len();
        plan.report.conflicts = plan.conflicts.keys().cloned().collect();
        self.save(&plan, step)?;
        Ok(plan.report)
    }

    pub fn report(&self) -> io::Result<Option<(Action, Report, bool)>> {
        let Some(state) = self.state()? else {
            return Ok(None);
        };
        let mut report = self.plan(state.action)?.report;
        if let Some(late) = files::read_json::<BTreeSet<String>>(&self.journal.join("saves.json"))?
        {
            report.left.extend(late);
            report.left.sort();
            report.left.dedup();
        }
        Ok(Some((state.action, report, state.phase == Phase::Done)))
    }

    pub fn action(&self, action: Action) -> io::Result<Report> {
        self.action_with(action, &mut || Ok(()))
    }
    fn action_with(&self, action: Action, step: &mut Step<'_>) -> io::Result<Report> {
        self.recover()?;
        let state = self.state()?.ok_or_else(damaged)?;
        if state.phase == Phase::Prepared && state.action == action {
            return self.finish();
        }
        if state.phase != Phase::Done {
            return Err(changed("The project"));
        }
        if state.action == action {
            return Ok(self.plan(action)?.report);
        }
        if !matches!(
            (state.action, action),
            (Action::Land | Action::PutBack, Action::Undo) | (Action::Undo, Action::PutBack)
        ) {
            return Err(damaged());
        }
        // Reverse only the edits the last press actually made. A skipped
        // overlap must not be reintroduced by a later Put Back.
        let last = self.plan(state.action)?;
        last.project.check(&self.folder)?;
        let reverse = last
            .repo
            .as_ref()
            .map(|r| self.reverse_repo(r))
            .transpose()?;
        let proof = self.attempt(&last)?;
        let late = self.saves()?;
        files::remove_tree_synced(&self.dir(action))?;
        let mut plan = Plan {
            version: 2,
            project: Project::read(&self.folder)?,
            action,
            ..Default::default()
        };
        plan.report.left.extend(late);
        plan.repo = reverse;
        let protected = if last.repo.is_some() {
            Git::at(&self.folder).protected()?
        } else {
            BTreeSet::new()
        };
        for (name, edit) in &last.edits {
            if protected.contains(name)
                || !self.eligible(name)?
                || fs::symlink_metadata(self.folder.join(name)).is_ok_and(|meta| !meta.is_file())
                || live::behind_link(&self.folder, name)
            {
                plan.report.left.push(name.clone());
                continue;
            }
            let current = self.current(name)?;
            let change = &proof.edits[name];
            if current == edit.after {
                if let Some(file) = &change.after
                    && !file.identity.same(&self.folder.join(name))
                {
                    plan.report.left.push(name.clone());
                    continue;
                }
                let mut inverse = Edit {
                    before: edit.after.clone(),
                    after: edit.before.clone(),
                    bits: change.before.as_ref().map_or(edit.bits, |p| p.bits),
                };
                if let Some(old) = &change.after
                    && let Ok(info) = fs::symlink_metadata(self.folder.join(name))
                {
                    let bits = kuvo_os::files::permission_bits(&info);
                    if bits != old.bits {
                        inverse.bits = bits;
                    }
                }
                plan.edits.insert(name.clone(), inverse);
                continue;
            }
            if let Some(file) = &current {
                self.remember(name, file)?;
            }
            self.compare(
                &mut plan,
                name,
                [edit.after.as_ref(), current.as_ref(), edit.before.as_ref()],
                "",
                false,
            )?;
            if current.is_none()
                && let Some(restored) = plan.edits.get_mut(name)
            {
                restored.bits = edit.bits;
            }
        }

        plan.report.files = plan.edits.len();
        self.save(&plan, step)?;
        self.start_writing(step)
    }

    pub fn export_conflicts(&self, into: &Path) -> io::Result<()> {
        let plan = self.plan(Action::Land)?;
        for part in ["before", "home", "away", "combined"] {
            files::create_private_dirs(&into.join(part))?;
        }
        for (name, row) in plan.conflicts {
            for (part, file) in [("before", row.base), ("home", row.home), ("away", row.away)] {
                if let Some(file) = file {
                    let at = into.join(part).join(&name);
                    if live::behind_link(into, &format!("{part}/{name}")) {
                        return Err(damaged());
                    }
                    files::write_atomic(&at, &self.bytes(&file)?)?;
                }
            }
        }
        Ok(())
    }

    pub fn combined(&self, into: &Path) -> io::Result<()> {
        if !self
            .state()?
            .is_some_and(|s| s.action == Action::Land && s.phase == Phase::Prepared)
        {
            return Err(damaged());
        }
        let plan = self.plan(Action::Land)?;
        let mut answers = BTreeMap::new();
        for (name, row) in plan.conflicts {
            plan.project.check(&self.folder)?;
            if !self.eligible(&name)? || self.current(&name)? != row.home {
                return Err(changed(&name));
            }
            let path = format!("combined/{name}");
            if live::behind_link(into, &path) {
                return Err(damaged());
            }
            let mut file = kuvo_os::files::open_plain(&into.join(path))?;
            let mut text = String::new();
            use io::Read;
            file.read_to_string(&mut text)?;
            let marker = |s: &str| {
                s.lines()
                    .any(|line| line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> "))
            };
            if marker(&text) {
                let mut already = false;
                for file in [&row.base, &row.home, &row.away].into_iter().flatten() {
                    if marker(utf8(&self.bytes(file)?)?) {
                        already = true;
                        break;
                    }
                }
                if !already {
                    return Err(io::Error::other(format!(
                        "{name} still has conflict marks."
                    )));
                }
            }
            let mode = row
                .home
                .as_ref()
                .or(row.away.as_ref())
                .map(|file| file.mode.as_str())
                .unwrap_or("100644");
            let data = if plan.repo.is_some() {
                Git::scratch(&self.folder, &self.cache)?.filtered(&name, text.as_bytes())?
            } else {
                text.into_bytes()
            };
            answers.insert(name, self.keep(&data, mode)?);
        }
        if answers.is_empty() {
            return Err(damaged());
        }
        files::write_atomic(
            &self.dir(Action::Land).join("resolved.json"),
            &serde_json::to_vec(&answers)?,
        )
    }

    #[cfg(test)]
    fn apply_with(
        &self,
        base: &Snapshot,
        here: &Snapshot,
        away: &Snapshot,
        action: Action,
        place: &str,
        step: &mut Step<'_>,
    ) -> io::Result<()> {
        self.plan_landing(base, here, away, action, place, step)?;
        self.start_writing(step).map(|_| ())
    }
}
