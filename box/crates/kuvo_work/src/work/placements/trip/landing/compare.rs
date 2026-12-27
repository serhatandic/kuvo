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
fn endings(bytes: &[u8], local: Option<&[u8]>) -> Vec<u8> {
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
    /// Check the live index and ignore rules before opening a working
    /// file. A private replacement can appear even after preparation.
    pub(super) fn eligible(&self, name: &str) -> io::Result<bool> {
        if !valid(name) || live::behind_link(&self.folder, name) {
            return Ok(false);
        }
        let here = self.folder.join(name);
        let missing = match fs::symlink_metadata(&here) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => true,
            Err(e) => return Err(e),
            Ok(m) if !m.is_file() => return Ok(false),
            _ => false,
        };
        for p in Path::new(name)
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
        {
            if self.folder.join(p).join(".git").try_exists()? {
                return Ok(false);
            }
        }
        if !self.folder.join(".git").try_exists()? {
            return Ok(!skip(name));
        }
        let git = Git::at(&self.folder);
        let flags = git.run(&["--literal-pathspecs", "ls-files", "-v", "-z", "--", name])?;
        if let Some(flag) = flags.first() {
            return Ok(!git::hidden(*flag));
        }
        if missing {
            return Ok(true);
        }
        if skip(name) {
            return Ok(false);
        }
        Ok(git
            .optional(&["check-ignore", "--quiet", "--", name])?
            .is_none())
    }
    pub(super) fn remember(&self, name: &str, file: &File) -> io::Result<Vec<u8>> {
        if !self.eligible(name)? {
            return Err(changed(name));
        }
        let mut bytes = Vec::new();
        use io::Read;
        kuvo_os::files::open_plain(&self.folder.join(name))?.read_to_end(&mut bytes)?;
        if hex::encode(Sha256::digest(&bytes)) != file.digest {
            return Err(changed(name));
        }
        self.keep(&bytes, &file.mode)?;
        Ok(bytes)
    }
    pub(super) fn current(&self, name: &str) -> io::Result<Option<File>> {
        if !valid(name) || live::behind_link(&self.folder, name) {
            return Err(damaged());
        }
        let path = self.folder.join(name);
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
            Ok(meta) if meta.is_file() => {
                if !self.eligible(name)? {
                    return Err(changed(name));
                }
                let mode = if pack::executable(&path) {
                    "100755"
                } else {
                    "100644"
                };
                Ok(Some(File {
                    digest: pack::digest_of(&path)?,
                    mode: mode.into(),
                }))
            }
            Ok(_) => Err(changed(name)),
        }
    }

    fn stored(&self, file: &File, git: bool, action: Action) -> io::Result<Vec<u8>> {
        if git {
            git::check_oid(&file.digest)?;
            Git::scratch(&self.folder, &self.cache)?.run(&["cat-file", "blob", &file.digest])
        } else if action != Action::Land {
            self.bytes(file)
        } else {
            if !pack::valid_id(&file.digest) {
                return Err(damaged());
            }
            let path = self.cache.join(&file.digest);
            let bytes = fs::read(path)?;
            if hex::encode(Sha256::digest(&bytes)) != file.digest {
                return Err(damaged());
            }
            Ok(bytes)
        }
    }

    pub(super) fn compare(
        &self,
        plan: &mut Plan,
        name: &str,
        sides: [Option<&File>; 3],
        place: &str,
        git: bool,
    ) -> io::Result<()> {
        let [a, b, c] = sides;
        let mut actual = self.current(name)?;
        if a == c || b == c {
            return Ok(());
        }
        let load = |side: Option<&File>| {
            side.map(|file| self.stored(file, git, plan.action))
                .transpose()
        };
        let local = load(b)?;
        let incoming = load(c)?;
        let base = if a == b {
            local.clone()
        } else {
            match load(a) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                other => other?,
            }
        };
        let normalize = |bytes: &[u8]| {
            if git {
                bytes.to_vec()
            } else {
                canonical(bytes)
            }
        };
        let normalized = |bytes: &Option<Vec<u8>>| bytes.as_deref().map(normalize);
        if normalized(&incoming) == normalized(&local)
            || a.is_some() == c.is_some() && normalized(&base) == normalized(&incoming)
        {
            return Ok(());
        }
        let mut path = name.to_owned();
        if actual.is_some() != b.is_some() {
            return Err(changed(name));
        }
        let raw = actual
            .as_ref()
            .map(|file| self.remember(name, file))
            .transpose()?;
        if git {
            if let (Some(data), Some(expected)) = (&raw, b) {
                if expected.mode == "120000" || actual.as_ref().is_some_and(|f| f.mode == "120000")
                {
                    if plan.action != Action::Land || a.is_some() && a != c {
                        plan.report.left.push(name.into());
                        return Ok(());
                    }
                } else {
                    let git = Git::scratch(&self.folder, &self.cache)?;
                    let oid = git
                        .pipe(
                            &["hash-object", "--stdin", &format!("--path={name}")],
                            data,
                            None,
                        )?
                        .stdout;
                    if utf8(&oid)?.trim() != expected.digest && local.as_ref() != Some(data) {
                        return Err(changed(name));
                    }
                }
            }
        } else if raw != local {
            return Err(changed(name));
        }
        let unchanged =
            a == b || (a.is_some() == b.is_some() && normalized(&base) == normalized(&local));
        let mut output = incoming.clone();
        if !unchanged {
            let is_binary = [&base, &local, &incoming]
                .into_iter()
                .flatten()
                .any(|data| binary(data));
            let merged = if let (Some(old), Some(here), Some(away)) = (&base, &local, &incoming)
                && !is_binary
            {
                self.merge(&normalize(old), &normalize(here), &normalize(away))?
            } else {
                None
            };
            if let Some(bytes) = merged {
                output = Some(bytes)
            } else if plan.action != Action::Land {
                plan.report.left.push(name.into());
                return Ok(());
            } else if is_binary && incoming.is_none() {
                plan.report.left.push(name.into());
                return Ok(());
            } else if is_binary && incoming.is_some() {
                path = self.beside(name, place, plan)?;
                actual = None;
                plan.report.beside.push(path.clone());
            } else {
                let keep = |data: Option<&Vec<u8>>, side: Option<&File>| {
                    data.zip(side)
                        .map(|(data, file)| self.keep(data, &file.mode))
                        .transpose()
                };
                plan.conflicts.insert(
                    name.into(),
                    Conflict {
                        base: keep(base.as_ref(), a)?,
                        home: actual,
                        away: keep(incoming.as_ref(), c)?,
                    },
                );
                return Ok(());
            }
        }
        let after = if let Some(bytes) = output {
            let mode = actual
                .as_ref()
                .or(c)
                .map(|f| f.mode.as_str())
                .unwrap_or("100644");
            let bytes = if mode == "120000" || binary(&bytes) {
                bytes
            } else if git {
                Git::scratch(&self.folder, &self.cache)?.filtered(name, &bytes)?
            } else {
                endings(&bytes, raw.as_deref())
            };
            Some(self.keep(&bytes, mode)?)
        } else {
            None
        };
        if actual != after {
            plan.edits.insert(
                path.clone(),
                Edit {
                    bits: self.permissions(
                        &path,
                        actual.as_ref().or(after.as_ref()).ok_or_else(damaged)?,
                    )?,
                    before: actual,
                    after,
                },
            );
        }
        Ok(())
    }

    fn merge(&self, old: &[u8], here: &[u8], away: &[u8]) -> io::Result<Option<Vec<u8>>> {
        let dir = tempfile::Builder::new()
            .prefix("trip-")
            .tempdir_in(&self.journal)?;
        for (name, data) in [("before", old), ("home", here), ("away", away)] {
            files::write_new(&dir.path().join(name), data)?;
        }
        if kuvo_services::git::safe::asks_to_install() {
            return Ok(None);
        }
        let result = Git::at(dir.path()).run(&["merge-file", "-p", "home", "before", "away"]);
        // A missing Git, a conflict and an unsuccessful merge all need help.
        Ok(result.ok())
    }

    fn beside(&self, name: &str, place: &str, plan: &Plan) -> io::Result<String> {
        let path = Path::new(name);
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?;
        let ext = path
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let place = place
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == ' ')
            .take(48)
            .collect::<String>();
        for n in 1..=1000 {
            let suffix = if n == 1 {
                String::new()
            } else {
                format!(" {n}")
            };
            let new = path
                .with_file_name(format!("{stem} (from {place}){suffix}{ext}"))
                .to_string_lossy()
                .replace('\\', "/");
            if !plan
                .reserved
                .contains(&new.nfc().collect::<String>().to_lowercase())
                && !plan.edits.keys().any(|p| p.eq_ignore_ascii_case(&new))
                && matches!(fs::symlink_metadata(self.folder.join(&new)),Err(e) if e.kind()==io::ErrorKind::NotFound)
            {
                return Ok(new);
            }
        }
        Err(changed(name))
    }
}
