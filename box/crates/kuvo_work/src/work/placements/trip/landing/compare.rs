use super::*;

fn binary(bytes: &[u8]) -> bool {
    bytes.contains(&0) || std::str::from_utf8(bytes).is_err()
}
fn canonical(bytes: &[u8]) -> Vec<u8> {
    if binary(bytes) {
        return bytes.to_vec();
    }
    bytes
        .iter()
        .enumerate()
        .filter_map(|(i, b)| (*b != b'\r' || bytes.get(i + 1) != Some(&b'\n')).then_some(*b))
        .collect()
}
pub(super) fn endings(bytes: &[u8], local: Option<&[u8]>) -> Vec<u8> {
    if binary(bytes) {
        return bytes.to_vec();
    }
    if let Some(home) = local {
        if home.windows(2).any(|s| s == b"\r\n")
            && !home
                .iter()
                .enumerate()
                .any(|(i, b)| *b == b'\n' && (i == 0 || home[i - 1] != b'\r'))
        {
            return canonical(bytes)
                .split(|b| *b == b'\n')
                .collect::<Vec<_>>()
                .join(&b"\r\n"[..]);
        }
        return canonical(bytes);
    }
    bytes.to_owned()
}

impl Landing {
    // Git can silently replace an ignored file. Check *every* addition,
    // including its parents, regardless of ignore rules or sparsity.
    fn occupied(&self, name: &str, local: &Map) -> io::Result<bool> {
        if !valid(name) {
            return Err(damaged());
        }
        let mut dir = self.folder.clone();
        for component in name.split('/').take(name.matches('/').count()) {
            dir.push(component);
            match fs::symlink_metadata(&dir) {
                Ok(m) if !m.is_dir() || dir.join(".git").try_exists()? => return Ok(true),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
                Err(e) => return Err(e),
                _ => {}
            }
        }
        match fs::symlink_metadata(self.folder.join(name)) {
            Ok(m) => Ok(!local.contains_key(name) || !m.is_file()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(local.contains_key(name)),
            Err(e) => Err(e),
        }
    }

    pub(super) fn blocked(
        &self,
        name: &str,
        local: &Map,
        left: &BTreeSet<String>,
    ) -> io::Result<bool> {
        Ok(protected(left, name) || self.occupied(name, local)?)
    }

    pub(super) fn copy_side(
        &self,
        git: &Git<'_>,
        side: &str,
        name: &str,
        file: &File,
    ) -> io::Result<()> {
        if !valid(name) {
            return Err(damaged());
        }
        let path = self.journal.join(side).join(name);
        files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
        files::write_atomic(&path, &git.run(&["cat-file", "blob", &file.digest])?)
    }

    pub(super) fn compare(
        &self,
        git: &Git<'_>,
        p: &mut Plan,
        old: Map,
        local: Map,
        incoming: Map,
        left: &BTreeSet<String>,
    ) -> io::Result<()> {
        let mut edits = BTreeMap::new();
        for name in old.keys().chain(incoming.keys()).collect::<BTreeSet<_>>() {
            let (a, b, c) = (old.get(name), local.get(name), incoming.get(name));
            if a == c || b == c {
                continue;
            }
            // With no home file there is no mode to reconcile. An
            // executable arriving over a deletion keeps its own mode.
            let restore = p.action == Action::Land && b.is_none();
            if self.blocked(name, &local, left)?
                || unsupported(a, if restore { None } else { c })
                || unsupported(b, c)
            {
                p.report.left.push(name.clone());
                continue;
            }
            if a == b {
                if p.plain
                    && p.action == Action::Land
                    && let (Some(home), Some(away)) = (b, c)
                {
                    let content = |f: &File| git.run(&["cat-file", "blob", &f.digest]);
                    let bytes = endings(&content(away)?, Some(&content(home)?));
                    let result = blob(git, &bytes, home)?;
                    if &result != home {
                        edits.insert(name.clone(), Some(result));
                    }
                } else {
                    edits.insert(name.clone(), c.cloned());
                }
                continue;
            }
            // Only forward landings prefer an edit over a deletion. In
            // reverse an overlapping edit must still refuse the action.
            if p.action == Action::Land && (b.is_none() || c.is_none()) {
                if let Some(away) = c {
                    edits.insert(name.clone(), Some(away.clone()));
                } else {
                    p.report.files += 1;
                }
                continue;
            }
            if let (Some(base), Some(home), Some(away)) = (a, b, c)
                && git.run(&["cat-file", "-e", &base.digest]).is_ok()
                && let Some(file) = self.merge(git, [base, home, away], p.plain)?
            {
                if &file != home {
                    edits.insert(name.clone(), Some(file));
                }
                continue;
            }
            p.report.conflicts.push(name.clone());
            if p.action == Action::Land {
                if let Some(base) = a
                    && git.run(&["cat-file", "-e", &base.digest]).is_ok()
                {
                    self.copy_side(git, "before", name, base)?;
                }
                if let Some(away) = c {
                    self.copy_side(git, "away", name, away)?;
                }
            }
        }
        if p.action != Action::Land && (!p.report.conflicts.is_empty() || !p.report.left.is_empty())
        {
            return Err(io::Error::other(format!(
                "These files changed since then: {}",
                p.report
                    .conflicts
                    .iter()
                    .chain(&p.report.left)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        p.report.files += edits.len();
        p.after.work = git.patch_tree(Some(&p.before.work), &edits, p.before.work.len())?;
        Ok(())
    }

    fn merge(&self, git: &Git<'_>, versions: [&File; 3], plain: bool) -> io::Result<Option<File>> {
        let dir = tempfile::Builder::new()
            .prefix("trip-")
            .tempdir_in(&self.journal)?;
        let mut home = None;
        for (name, file) in ["before", "home", "away"].into_iter().zip(versions) {
            let data = git.run(&["cat-file", "blob", &file.digest])?;
            if binary(&data) {
                return Ok(None);
            }
            let text = if plain {
                canonical(&data)
            } else {
                data.clone()
            };
            files::write_new(&dir.path().join(name), &text)?;
            if name == "home" && plain {
                home = Some(data);
            }
        }
        let Ok(data) = Git::at(dir.path()).run(&["merge-file", "-p", "home", "before", "away"])
        else {
            return Ok(None);
        };
        Ok(Some(blob(
            git,
            &endings(&data, home.as_deref()),
            versions[1],
        )?))
    }
}

pub(super) fn unsupported(a: Option<&File>, b: Option<&File>) -> bool {
    a.zip(b).is_some_and(|(a, b)| a.mode != b.mode)
        || [a, b].into_iter().flatten().any(|f| f.mode == "120000")
}

fn blob(git: &Git<'_>, data: &[u8], like: &File) -> io::Result<File> {
    let out = git.pipe(&["hash-object", "-w", "--stdin"], data, None)?;
    Ok(File {
        digest: utf8(&out.stdout)?.trim().to_owned(),
        mode: like.mode.clone(),
    })
}
