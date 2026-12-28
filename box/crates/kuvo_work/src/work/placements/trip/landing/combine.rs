//! An attempt owns its inputs and output, never the worktree. Only the
//! matching turn can turn a result into a pair of trees for checkout.
use super::*;
use kuvo_os::files::{PinnedDirectory, plain_directory, plain_file};
use std::io::Read;

pub(in crate::work::placements::trip) struct Attempt {
    pub folder: PathBuf,
    pub turn: String,
    filemode: bool,
    here: BTreeMap<String, (File, [u8; 32])>,
}

fn input(path: &Path, bytes: &[u8]) -> io::Result<()> {
    files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
    files::write_new(path, bytes)?;
    let mut permissions = fs::metadata(path)?.permissions();
    permissions.set_readonly(true);
    fs::set_permissions(path, permissions)
}

// Read only named regular files. A link, pipe or missing result is
// equivalent to declining that file. Never enumerate the agent's output.
pub(super) fn open_regular(root: &Path, name: &str) -> io::Result<Option<fs::File>> {
    if !valid(name) {
        return Err(damaged());
    }
    let mut dir = PinnedDirectory::open(root)?;
    let mut path = root.to_path_buf();
    let mut parts = name.split('/');
    let leaf = parts.next_back().ok_or_else(damaged)?;
    for part in parts {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(m) if plain_directory(&path, &m) => dir = dir.open_dir(part)?,
            Ok(_) => return Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        }
    }
    path.push(leaf);
    match fs::symlink_metadata(&path) {
        Ok(m) if !plain_file(&path, &m) => return Ok(None),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        _ => {}
    }
    match dir.open_entry(leaf) {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidData | io::ErrorKind::NotFound
            ) =>
        {
            Ok(None)
        }
        other => other.map(Some),
    }
}

fn regular(root: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    open_regular(root, name)?
        .map(|file| contents(file, name))
        .transpose()
}

fn contents(file: fs::File, name: &str) -> io::Result<Vec<u8>> {
    let meta = file.metadata()?;
    pack::Budget::Copy.check(meta.len())?;
    let mut bytes = Vec::new();
    file.take(meta.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(changed(name));
    }
    Ok(bytes)
}

fn blob(git: &Git<'_>, name: &str, mode: &str, bytes: &[u8]) -> io::Result<File> {
    let out = git.pipe(
        &["hash-object", "-w", "--path", name, "--stdin"],
        bytes,
        None,
    )?;
    let digest = utf8(&out.stdout)?.trim().to_owned();
    git::check_oid(&digest)?;
    Ok(File {
        digest,
        mode: mode.into(),
    })
}

impl Attempt {
    pub(in crate::work::placements::trip) fn names(&self) -> Vec<&str> {
        self.here.keys().map(String::as_str).collect()
    }

    fn new(journal: &Path, turn: String, filemode: bool) -> io::Result<Self> {
        let parent = journal.join("combine");
        files::create_private_dirs(&parent)?;
        if !plain_directory(&parent, &fs::symlink_metadata(&parent)?)
            || !valid(&turn)
            || turn.contains('/')
        {
            return Err(damaged());
        }
        let folder = parent.join(&turn);
        fs::create_dir(&folder)?;
        for side in ["before", "here", "away", "result"] {
            files::create_private_dirs(&folder.join(side))?;
        }
        Ok(Self {
            folder,
            turn,
            filemode,
            here: BTreeMap::new(),
        })
    }
}

impl Landing {
    // Ask the real index, never the checkout's temporary one. Only ordinary
    // tracked files and non-excluded untracked files can go to the agent.
    pub(super) fn hidden_inputs(&self, p: &Plan, git: &Git<'_>) -> io::Result<BTreeSet<String>> {
        if p.plain {
            return Ok(BTreeSet::new());
        }
        let mut hidden: BTreeSet<_> = p.report.conflicts.iter().cloned().collect();
        // An intent-to-add entry also has flag H. A private template needs
        // actual staged contents, just as it does when packing a trip.
        let staged = if hidden.iter().any(|name| skip(name)) {
            git.tree(&git.index_tree()?)?
        } else {
            Map::new()
        };
        let files = Git::at(&self.folder).run(&[
            "ls-files",
            "-v",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])?;
        for entry in utf8(&files)?.split_terminator('\0') {
            let (flag, name) = entry.split_once(' ').ok_or_else(damaged)?;
            if hidden.contains(name)
                && matches!(flag, "H" | "?")
                && (!skip(name) || flag == "H" && staged.contains_key(name))
            {
                hidden.remove(name);
            }
        }
        Ok(hidden)
    }

    // A path that stopped being a project file stays out on later attempts
    // too. The original away version remains alongside the Undo trees.
    fn inputs(
        &self,
        p: &mut Plan,
        git: &Git<'_>,
        mut visit: impl FnMut(&str, &File, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let local = git.tree(&p.after.work)?;
        let hidden = self.hidden_inputs(p, git)?;
        let conflicts = std::mem::take(&mut p.report.conflicts);
        let count = conflicts.len();
        let mut result = Ok(());
        for name in conflicts {
            if let Some(original) = local.get(&name)
                && !self.blocked(&name, &local, &hidden)?
                && let Some(file) = open_regular(&self.folder, &name)?
            {
                // A conflicting edit can stop this turn, but still remember
                // every moved or excluded path before allowing a retry.
                if result.is_ok() {
                    result = contents(file, &name).and_then(|bytes| visit(&name, original, &bytes));
                }
                p.report.conflicts.push(name);
            } else {
                p.report.left.push(name);
            }
        }
        if p.report.conflicts.len() != count {
            self.save(p)?;
        }
        result
    }

    pub(in crate::work::placements::trip) fn offer(
        &self,
        next: impl FnOnce() -> io::Result<String>,
    ) -> io::Result<Option<Attempt>> {
        let mut p = self.plan(Action::Land)?;
        let git = self.git(p.plain)?;
        self.available(&p, &git)?;
        // Checking Git and copying many files can span a change to the
        // exclusions. Only offer bytes seen before the final Git check.
        let mut digests = BTreeMap::new();
        self.inputs(&mut p, &git, |name, _, bytes| {
            digests.insert(name.to_owned(), Sha256::digest(bytes));
            Ok(())
        })?;
        if digests.is_empty() {
            return Ok(None);
        }
        let filemode = cfg!(unix)
            && (p.plain
                || git
                    .optional(&["config", "--bool", "core.filemode"])?
                    .as_deref()
                    != Some("false"));
        let mut attempt = Attempt::new(&self.journal, next()?, filemode)?;
        self.inputs(&mut p, &git, |name, original, bytes| {
            let digest = Sha256::digest(bytes);
            if digests.get(name) != Some(&digest) {
                return Err(changed(name));
            }
            let mode = if !filemode {
                &original.mode
            } else if pack::executable(&self.folder.join(name)) {
                "100755"
            } else {
                "100644"
            };
            input(&attempt.folder.join("here").join(name), bytes)?;
            let saved = blob(&git, name, mode, bytes)?;
            attempt.here.insert(name.to_owned(), (saved, digest.into()));
            // Two independent additions have an empty common input.
            for side in ["before", "away"] {
                let bytes = regular(&self.journal, &format!("{side}/{name}"))?;
                if side == "away" && bytes.is_none() {
                    return Err(damaged());
                }
                input(
                    &attempt.folder.join(side).join(name),
                    &bytes.unwrap_or_default(),
                )?;
            }
            Ok(())
        })?;
        Ok((!attempt.here.is_empty()).then_some(attempt))
    }

    pub(in crate::work::placements::trip) fn combined(
        &self,
        attempt: Attempt,
    ) -> io::Result<Report> {
        self.prepare_combination(attempt)?;
        self.finish()
    }

    pub(super) fn prepare_combination(&self, attempt: Attempt) -> io::Result<()> {
        let mut state = self.state()?.ok_or_else(damaged)?;
        if state.action != Action::Land || state.phase != Phase::Done {
            return Err(damaged());
        }
        let mut p = self.plan(Action::Land)?;
        let git = self.git(p.plain)?;
        self.available(&p, &git)?;
        let turn = &attempt.turn;
        let mut before = BTreeMap::new();
        let mut result = BTreeMap::new();
        let plain = p.plain;
        // Even an omitted file must still match unless it has left the project.
        self.inputs(&mut p, &git, |name, _, bytes| {
            let (home, digest) = attempt.here.get(name).ok_or_else(damaged)?;
            if Sha256::digest(bytes)[..] != digest[..]
                || attempt.filemode
                    && pack::executable(&self.folder.join(name)) != (home.mode == "100755")
            {
                return Err(io::Error::other(format!(
                    "{name} changed here. Try again with the latest version."
                )));
            }
            if let Some(mut data) =
                regular(&self.journal, &format!("combine/{turn}/result/{name}"))?
            {
                if plain {
                    data = compare::endings(&data, Some(bytes));
                }
                let file = blob(&git, name, &home.mode, &data)?;
                before.insert(name.to_owned(), Some(home.clone()));
                result.insert(name.to_owned(), Some(file));
            }
            Ok(())
        })?;
        if p.report.conflicts.is_empty() {
            return Ok(());
        }
        if result.is_empty() {
            return Err(io::Error::other(
                "The agent left no combined files. Try again or use Undo.",
            ));
        }
        let tree = |files: &_| git.patch_tree(None, files, p.after.work.len());
        let pair = [tree(&before)?, tree(&result)?];
        self.checkout(&p, &git, true, false, Some(&pair))?;
        state.phase = Phase::Writing;
        state.result = Resolution::Pending;
        state.combination = Some(pair);
        state.write(&self.journal)
    }

    pub(super) fn publish_combination(
        &self,
        mut p: Plan,
        git: &Git<'_>,
        pair: &[String; 2],
    ) -> io::Result<Report> {
        if !p.report.conflicts.is_empty() {
            self.available(&p, git)?;
            let here = git.tree(&pair[0])?;
            let result = git.tree(&pair[1])?;
            if here.is_empty()
                || !here.keys().eq(result.keys())
                || !here.iter().all(|(name, file)| {
                    p.report.conflicts.binary_search(name).is_ok()
                        && !compare::unsupported(Some(file), result.get(name))
                })
            {
                return Err(damaged());
            }
            let skipped = self.checkout(&p, git, false, true, Some(pair))?;
            let mut forward = BTreeMap::new();
            let mut backward = BTreeMap::new();
            for name in std::mem::take(&mut p.report.conflicts) {
                if let Some(file) = result.get(&name)
                    && !skipped.contains(&name)
                {
                    forward.insert(name.clone(), Some(file.clone()));
                    backward.insert(name.clone(), Some(here[&name].clone()));
                    p.report.combined.push(name);
                } else {
                    p.report.left.push(name);
                }
            }
            // Keep the original reversal for clean files. Only these paths
            // get a newer Undo target, from the start of this attempt.
            let reverse = p.reverse.as_mut().ok_or_else(damaged)?;
            reverse.work = git.patch_tree(Some(&reverse.work), &backward, reverse.work.len())?;
            p.after.work = git.patch_tree(Some(&p.after.work), &forward, p.after.work.len())?;
            p.report.files += forward.len();
            self.save(&p)?;
        }
        self.record(Action::Land, Phase::Done)?;
        Ok(p.report)
    }
}
