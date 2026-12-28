//! An attempt owns its inputs and output, never the worktree. Only the
//! matching turn can turn a result into a pair of trees for checkout.
use super::*;
use kuvo_os::files::{PinnedDirectory, plain_directory, plain_file};
use std::io::Read;

pub(in crate::work::placements::trip) struct Attempt {
    pub folder: PathBuf,
    turn: String,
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
fn regular(root: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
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
    let file = match dir.open_entry(leaf) {
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(None),
        other => other?,
    };
    let meta = file.metadata()?;
    pack::Budget::Copy.check(meta.len())?;
    let mut bytes = Vec::new();
    file.take(meta.len() + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 != meta.len() {
        return Err(changed(name));
    }
    Ok(Some(bytes))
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

impl Landing {
    // A tracked template may have become local settings since landing.
    // Check the person's index both before sharing it and before checkout.
    pub(super) fn hidden_inputs(&self, p: &Plan, git: &Git<'_>) -> io::Result<BTreeSet<String>> {
        if p.plain {
            return Ok(BTreeSet::new());
        }
        let mut hidden = git.protected()?;
        let mut settings = p.report.conflicts.iter().filter(|n| skip(n)).peekable();
        if settings.peek().is_some() {
            let index = git.tree(&git.index_tree()?)?;
            hidden.extend(settings.filter(|n| !index.contains_key(*n)).cloned());
        }
        Ok(hidden)
    }

    pub(in crate::work::placements::trip) fn attempt(&self, turn: &str) -> io::Result<Attempt> {
        let p = self.plan(Action::Land)?;
        let git = self.git(p.plain)?;
        self.available(&p, &git)?;
        let local = git.tree(&p.after.work)?;
        let hidden = self.hidden_inputs(&p, &git)?;
        let parent = self.journal.join("combine");
        files::create_private_dirs(&parent)?;
        if !plain_directory(&parent, &fs::symlink_metadata(&parent)?)
            || !valid(turn)
            || turn.contains('/')
        {
            return Err(damaged());
        }
        let folder = parent.join(turn);
        fs::create_dir(&folder)?;
        for side in ["before", "here", "away", "result"] {
            files::create_private_dirs(&folder.join(side))?;
        }
        let filemode = cfg!(unix)
            && (p.plain
                || git
                    .optional(&["config", "--bool", "core.filemode"])?
                    .as_deref()
                    != Some("false"));
        let mut here = BTreeMap::new();
        for name in &p.report.conflicts {
            if self.blocked(name, &local, &hidden)? {
                return Err(changed(name));
            }
            let original = local.get(name).ok_or_else(|| changed(name))?;
            let mode = if !filemode {
                &original.mode
            } else if pack::executable(&self.folder.join(name)) {
                "100755"
            } else {
                "100644"
            };
            let bytes = regular(&self.folder, name)?.ok_or_else(|| changed(name))?;
            input(&folder.join("here").join(name), &bytes)?;
            let saved = blob(&git, name, mode, &bytes)?;
            here.insert(name.clone(), (saved, Sha256::digest(&bytes).into()));
            // Two independent additions have an empty common input.
            for side in ["before", "away"] {
                let bytes = regular(&self.journal, &format!("{side}/{name}"))?;
                if side == "away" && bytes.is_none() {
                    return Err(damaged());
                }
                input(&folder.join(side).join(name), &bytes.unwrap_or_default())?;
            }
        }
        Ok(Attempt {
            folder,
            turn: turn.to_owned(),
            filemode,
            here,
        })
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
        let p = self.plan(Action::Land)?;
        let git = self.git(p.plain)?;
        self.available(&p, &git)?;
        let turn = &attempt.turn;
        let mut before = BTreeMap::new();
        let mut result = BTreeMap::new();
        for (name, (home, _)) in &attempt.here {
            if let Some(mut data) =
                regular(&self.journal, &format!("combine/{turn}/result/{name}"))?
            {
                if p.plain {
                    let original = git.run(&["cat-file", "blob", &home.digest])?;
                    data = compare::endings(&data, Some(&original));
                }
                let file = blob(&git, name, &home.mode, &data)?;
                before.insert(name.clone(), Some(home.clone()));
                result.insert(name.clone(), Some(file));
            }
        }
        if result.is_empty() {
            return Err(io::Error::other(
                "The agent left no combined files. Try again or use Undo.",
            ));
        }
        let tree = |files: &_| git.patch_tree(None, files, p.after.work.len());
        let pair = [tree(&before)?, tree(&result)?];
        self.checkout(&p, &git, true, false, Some(&pair))?;
        // Check even omitted files, and raw bytes even when Git normalizes them.
        let hidden = self.hidden_inputs(&p, &git)?;
        for (name, (home, digest)) in &attempt.here {
            if protected(&hidden, name)
                || !regular(&self.folder, name)?
                    .is_some_and(|b| Sha256::digest(&b)[..] == digest[..])
                || attempt.filemode
                    && pack::executable(&self.folder.join(name)) != (home.mode == "100755")
            {
                return Err(io::Error::other(format!(
                    "{name} changed here. Try again with the latest version."
                )));
            }
        }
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
