//! Read through the project's Git settings, with a private index and object directory.
//! No refs, index locks or staged blobs are created in the project we are taking along.
use super::*;
use kuvo_services::git::safe;
use std::io::Write;
use std::process::{Command, Output, Stdio};

pub(super) struct Git<'a> {
    folder: &'a Path,
    scratch: Option<(&'a Path, PathBuf, tempfile::TempDir)>,
}

impl<'a> Git<'a> {
    pub(super) fn at(folder: &'a Path) -> Self {
        Self {
            folder,
            scratch: None,
        }
    }

    pub(super) fn scratch(folder: &'a Path, cache: &'a Path) -> io::Result<Self> {
        let git = Self::at(folder);
        let common = git.text(&["rev-parse", "--path-format=absolute", "--git-common-dir"])?;
        let objects = PathBuf::from(common).join("objects");
        fs::create_dir_all(cache.join("objects"))?;
        Ok(Self {
            folder,
            scratch: Some((
                cache,
                objects,
                tempfile::Builder::new().prefix("trip-").tempdir_in(cache)?,
            )),
        })
    }

    /// The working directory can itself be below a different repository.
    /// Always bind both paths explicitly for a plain project.
    pub(super) fn plain(folder: &'a Path, cache: &'a Path) -> io::Result<Self> {
        let dir = cache.join("plain.git");
        if !dir.join("HEAD").is_file() {
            Self::at(cache).run(&["init", "--quiet", "--bare", "plain.git"])?;
        }
        let attrs = dir.join("info/attributes");
        if !attrs.is_file() {
            kuvo_store::files::write_atomic(
                &attrs,
                b"* -text -filter -ident -working-tree-encoding\n",
            )?;
        }
        fs::create_dir_all(cache.join("objects"))?;
        Ok(Self {
            folder,
            scratch: Some((
                cache,
                PathBuf::new(),
                tempfile::Builder::new().prefix("trip-").tempdir_in(cache)?,
            )),
        })
    }

    /// Convert plain-folder content addresses in one process.
    pub(super) fn plain_map(
        &self,
        files: &BTreeMap<String, File>,
    ) -> io::Result<BTreeMap<String, File>> {
        let cache = self.scratch.as_ref().ok_or_else(damaged)?.0;
        let mut map = BTreeMap::new();
        let mut paths = String::new();
        let mut present = Vec::new();
        for (name, file) in files {
            if !valid(name) || !pack::valid_id(&file.digest) || private(name) {
                return Err(damaged());
            }
            let path = cache.join(&file.digest);
            if !pack::verified(&path, &file.digest)? {
                return Err(damaged());
            }
            let s = path.to_str().ok_or_else(damaged)?;
            if s.contains(['\r', '\n']) {
                return Err(damaged());
            }
            paths.push_str(s);
            paths.push('\n');
            present.push((name, file));
        }
        let hashes = self.pipe(
            &["hash-object", "-w", "--no-filters", "--stdin-paths"],
            paths.as_bytes(),
            None,
        )?;
        let mut ids = utf8(&hashes.stdout)?.lines();
        for (name, file) in present {
            let id = ids.next().ok_or_else(damaged)?;
            check_oid(id)?;
            map.insert(
                name.clone(),
                File {
                    digest: id.into(),
                    mode: if file.mode == "100755" && !cfg!(windows) {
                        "100755"
                    } else {
                        "100644"
                    }
                    .into(),
                },
            );
        }
        Ok(map)
    }
    fn command(&self, args: &[&str]) -> io::Result<Command> {
        let args = safe::own_args(
            &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            Some(self.folder),
            Some(pack::GIT_FOR),
        )
        .map_err(io::Error::other)?;
        let mut command = kuvo_os::git::command();
        command
            .args(args)
            .current_dir(self.folder)
            .env_clear()
            .envs(kuvo_services::vault::command_environment())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::piped());
        #[cfg(test)]
        command
            .env(
                "GIT_CONFIG_GLOBAL",
                self.folder.join(".git/test-global-config"),
            )
            .env("GIT_CONFIG_NOSYSTEM", "1");
        if let Some((cache, objects, index)) = &self.scratch {
            command
                .env("GIT_INDEX_FILE", index.path().join("index"))
                .env("GIT_OBJECT_DIRECTORY", cache.join("objects"))
                .env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    std::env::join_paths([objects]).map_err(io::Error::other)?,
                );

            if objects.as_os_str().is_empty() {
                command
                    .env("GIT_DIR", cache.join("plain.git"))
                    .env("GIT_WORK_TREE", self.folder)
                    .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .env("GIT_CONFIG_GLOBAL", cache.join("plain.git/no-global"));
            }
        }
        Ok(command)
    }

    pub(super) fn pipe(
        &self,
        args: &[&str],
        input: &[u8],
        out: Option<fs::File>,
    ) -> io::Result<Output> {
        let mut cmd = self.command(args)?;
        if let Some(file) = out {
            cmd.stdout(file);
        }
        let mut child = cmd.stdin(Stdio::piped()).spawn()?;
        let mut stdin = child.stdin.take().unwrap();
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || stdin.write_all(input));
            let output = child.wait_with_output()?;
            writer
                .join()
                .map_err(|_| io::Error::other("Git stopped reading the project."))??;
            check(args, output)
        })
    }

    pub(super) fn run(&self, args: &[&str]) -> io::Result<Vec<u8>> {
        Ok(check(args, self.command(args)?.output()?)?.stdout)
    }
    pub(super) fn text(&self, args: &[&str]) -> io::Result<String> {
        Ok(utf8(&self.run(args)?)?.trim_end_matches('\n').to_owned())
    }
    pub(super) fn optional(&self, args: &[&str]) -> io::Result<Option<String>> {
        let out = self.command(args)?.output()?;
        if out.status.code() == Some(1) {
            return Ok(None);
        }
        Ok(Some(
            utf8(&check(args, out)?.stdout)?
                .trim_end_matches('\n')
                .to_owned(),
        ))
    }

    /// Exclude generated directories only when asking about ignored files.
    /// Ask Git for individual names even inside an ignored directory.
    pub(super) fn ignored(&self, patterns: &[&str]) -> io::Result<Vec<String>> {
        let excluded = pack::SKIPPED.map(|dir| format!(":(exclude,glob)**/{dir}/**"));
        let mut args = vec![
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
            "--",
        ];
        args.extend_from_slice(patterns);
        args.extend(excluded.iter().map(String::as_str));
        let names = self.run(&args)?;
        Ok(utf8(&names)?
            .split_terminator('\0')
            .map(str::to_owned)
            .collect())
    }

    pub(super) fn tree(&self, tree: &str) -> io::Result<BTreeMap<String, File>> {
        check_oid(tree)?;
        let mut files = BTreeMap::new();
        let rows = self.run(&["ls-tree", "-rzl", "--full-tree", tree])?;
        let mut size = 0u64;
        for row in utf8(&rows)?.split_terminator('\0') {
            let (meta, name) = row.split_once('\t').ok_or_else(damaged)?;
            let mut parts = meta.split_whitespace();
            let mode = parts.next().ok_or_else(damaged)?;
            if parts.next() != Some("blob") {
                return Err(submodules());
            }
            let digest = parts.next().ok_or_else(damaged)?.to_owned();
            let len = parts
                .next()
                .ok_or_else(damaged)?
                .parse::<u64>()
                .map_err(|_| damaged())?;
            size = size.checked_add(len).ok_or_else(pack::too_big)?;
            pack::check_file_size(name, size)?;
            if files.len() >= pack::MAX_ENTRIES {
                return Err(pack::too_many());
            }
            files.insert(
                name.to_owned(),
                File {
                    digest,
                    mode: mode.to_owned(),
                },
            );
        }
        Ok(files)
    }

    fn roots<'b>(trees: &'b Trees, prior: Option<&'b Trees>) -> (Option<&'b str>, Option<&'b str>) {
        if let Some(old) = prior
            && old.head == trees.head
        {
            (Some(&old.index), Some(&old.work))
        } else {
            (trees.head.as_deref(), trees.head.as_deref())
        }
    }

    pub(super) fn delta(&self, trees: &Trees, prior: Option<&Trees>) -> io::Result<Changes> {
        let diff = |base: Option<&str>, new: &str| -> io::Result<_> {
            if base == Some(new) {
                return Ok(BTreeMap::new());
            }
            let old = base
                .map(|id| self.tree(id))
                .transpose()?
                .unwrap_or_default();
            let current = self.tree(new)?;
            let mut delta = BTreeMap::new();
            for name in old.keys().chain(current.keys()) {
                if old.get(name) != current.get(name) {
                    delta.insert(name.clone(), current.get(name).cloned());
                }
            }
            Ok(delta)
        };
        // After going on to a third computer, the original working
        // trees may exist only at home. Both ends can use HEAD instead.
        let from_head = prior.is_some_and(|p| {
            p.head == trees.head
                && [&p.index, &p.work]
                    .into_iter()
                    .any(|id| check_oid(id).is_err() || self.run(&["cat-file", "-e", id]).is_err())
        });
        let (staged, work) = Self::roots(trees, if from_head { None } else { prior });
        Ok(Changes {
            from_head,
            setup: if prior.is_none_or(|p| p.branch.is_none() || p.branch != trees.branch) {
                Some(Setup::read(self, trees)?)
            } else {
                None
            },
            trees: trees.clone(),
            index: diff(staged, &trees.index)?,
            work: diff(work, &trees.work)?,
        })
    }

    pub(super) fn send_changes(
        &self,
        changes: &Changes,
        prior: Option<&Trees>,
        into: &Path,
    ) -> io::Result<bool> {
        let mut ids = BTreeSet::new();
        for file in changes
            .index
            .values()
            .chain(changes.work.values())
            .flatten()
        {
            ids.insert(file.digest.as_str());
        }
        if let Some(head) = changes.trees.head.as_deref()
            && prior.and_then(|p| p.head.as_deref()) != Some(head)
        {
            ids.insert(head);
        }
        if ids.is_empty() {
            return Ok(false);
        }
        let mut revs = String::new();
        for id in ids {
            check_oid(id)?;
            revs.push_str(&format!("{id}\n"));
        }
        if let Some(old) = prior {
            for id in old.ids() {
                check_oid(id)?;
                if self.run(&["cat-file", "-e", id]).is_ok() {
                    revs.push_str(&format!("^{id}\n"));
                }
            }
        }
        self.pack_revisions(&revs, into)?;
        Ok(true)
    }

    pub(super) fn pack_revisions(&self, revs: &str, into: &Path) -> io::Result<()> {
        kuvo_store::files::write_generated(into, |file| {
            self.pipe(
                &[
                    "pack-objects",
                    "--quiet",
                    "--stdout",
                    "--revs",
                    "--thin",
                    "--delta-base-offset",
                ],
                revs.as_bytes(),
                Some(file.try_clone()?),
            )?;
            Ok(())
        })
    }

    pub(super) fn restore(&self, changes: &Changes, prior: Option<&Trees>) -> io::Result<()> {
        let trees = &changes.trees;
        let (index, work) = Self::roots(trees, if changes.from_head { None } else { prior });
        for (base, delta, expected) in [
            (index, &changes.index, &trees.index),
            (work, &changes.work, &trees.work),
        ] {
            check_oid(expected)?;
            if self.patch_tree(base, delta, expected.len())? != *expected {
                return Err(damaged());
            }
        }
        Ok(())
    }

    pub(super) fn patch_tree(
        &self,
        base: Option<&str>,
        delta: &BTreeMap<String, Option<File>>,
        width: usize,
    ) -> io::Result<String> {
        if let Some(id) = base {
            check_oid(id)?;
            self.run(&["read-tree", id])?;
        } else {
            self.run(&["read-tree", "--empty"])?;
        }
        self.edit_index(delta, width)
    }

    pub(super) fn protected(&self) -> io::Result<BTreeSet<String>> {
        let flags = Git::at(self.folder).run(&["ls-files", "-v", "-z"])?;
        let mut protected = BTreeSet::new();
        for line in utf8(&flags)?.split_terminator('\0') {
            if hidden(*line.as_bytes().first().ok_or_else(damaged)?) {
                protected.insert(line.get(2..).ok_or_else(damaged)?.to_owned());
            }
        }
        Ok(protected)
    }

    pub(super) fn edit_index(
        &self,
        delta: &BTreeMap<String, Option<File>>,
        width: usize,
    ) -> io::Result<String> {
        let mut rows = Vec::new();
        for (name, file) in delta
            .iter()
            .filter(|(_, file)| file.is_none())
            .chain(delta.iter().filter(|(_, file)| file.is_some()))
        {
            if !valid(name) {
                return Err(damaged());
            }
            if let Some(file) = file {
                if !matches!(file.mode.as_str(), "100644" | "100755" | "120000") {
                    return Err(damaged());
                }
                check_oid(&file.digest)?;
                rows.extend_from_slice(
                    format!("{} {}\t{name}\0", file.mode, file.digest).as_bytes(),
                );
            } else {
                rows.extend_from_slice(format!("0 {}\t{name}\0", "0".repeat(width)).as_bytes());
            }
        }
        self.pipe(&["update-index", "-z", "--index-info"], &rows, None)?;
        self.text(&["write-tree"])
    }

    pub(super) fn index_path(&self) -> io::Result<PathBuf> {
        self.scratch
            .as_ref()
            .map(|(_, _, dir)| dir.path().join("index"))
            .ok_or_else(damaged)
    }

    /// A copy retains Git's interpretation of intent-to-add. Rebuilding
    /// from ls-files --stage would turn that mark into an empty staged blob.
    pub(super) fn index_tree(&self) -> io::Result<String> {
        let path = PathBuf::from(Git::at(self.folder).text(&[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "index",
        ])?);
        match kuvo_os::files::open_plain(&path) {
            Ok(mut src) => kuvo_store::files::write_generated(&self.index_path()?, |out| {
                io::copy(&mut src, out).map(|_| ())
            })?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                self.run(&["read-tree", "--empty"])?;
            }
            Err(err) => return Err(err),
        }
        self.text(&["write-tree"])
    }

    /// Retain both temporary trees, including blobs whose only other
    /// reference is in the person's index. Never rely on the alternate's GC.
    pub(super) fn retain(&self, trees: &Trees) -> io::Result<()> {
        let stored = self.index_path()?.with_file_name("keep");
        let have = trees.head.as_ref().map(|head| Trees {
            branch: None,
            head: None,
            index: head.clone(),
            work: head.clone(),
        });
        let own = Trees {
            head: None,
            branch: None,
            index: trees.index.clone(),
            work: trees.work.clone(),
        };
        self.send(&own, have.as_ref(), &stored)?;
        self.import(&stored)
    }

    pub(super) fn ancestor(&self, from: &str, to: &str) -> io::Result<bool> {
        check_oid(from)?;
        check_oid(to)?;
        Ok(self
            .optional(&["merge-base", "--is-ancestor", from, to])?
            .is_some())
    }

    pub(super) fn send(&self, trees: &Trees, prior: Option<&Trees>, path: &Path) -> io::Result<()> {
        let mut revs = String::new();
        for id in trees.ids() {
            check_oid(id)?;
            revs.push_str(&format!("{id}\n"));
        }
        if let Some(old) = prior {
            for id in old.ids() {
                check_oid(id)?;
                if self.run(&["cat-file", "-e", id]).is_ok() {
                    revs.push_str(&format!("^{id}\n"));
                }
            }
        }
        kuvo_store::files::write_generated(path, |file| {
            self.pipe(
                &["pack-objects", "--quiet", "--stdout", "--revs"],
                revs.as_bytes(),
                Some(file.try_clone()?),
            )?;
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn import(&self, path: &Path) -> io::Result<()> {
        let args = ["-c", "core.fsync=committed", "index-pack", "--strict", "--stdin", "--fix-thin"];
        check(
            &args,
            self.command(&args)?.stdin(fs::File::open(path)?).output()?,
        )?;
        Ok(())
    }

    pub(super) fn install(&self, trees: &Trees) -> io::Result<()> {
        for id in trees.ids() {
            check_oid(id)?;
        }
        self.run(&["config", "core.autocrlf", "input"])?;
        self.run(&["config", "core.longpaths", "true"])?;
        if let Some(branch) = &trees.branch {
            if !branch.starts_with("refs/heads/") {
                return Err(damaged());
            }
            self.run(&["check-ref-format", branch])?;
            self.run(&["symbolic-ref", "HEAD", branch])?;
        }
        if let Some(commit) = &trees.head {
            if trees.branch.is_some() {
                self.run(&["update-ref", "HEAD", commit])?;
            } else {
                self.run(&["update-ref", "--no-deref", "HEAD", commit])?;
            }
        }
        let disk = Disk::here(self.folder)?;
        for id in trees.ids() {
            disk.check(self.tree(id)?.keys().map(String::as_str))?;
        }
        self.run(&["read-tree", &trees.work])?;
        self.run(&["checkout-index", "--all"])?;
        self.run(&["read-tree", &trees.index])?;
        Ok(())
    }
}

fn check(args: &[&str], out: Output) -> io::Result<Output> {
    if out.status.success() {
        Ok(out)
    } else {
        Err(io::Error::other(format!(
            "Git couldn’t finish {} in the project.",
            args[0]
        )))
    }
}

pub(super) fn check_oid(id: &str) -> io::Result<()> {
    if !matches!(id.len(), 40 | 64) || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(damaged());
    }
    Ok(())
}

fn submodules() -> io::Error {
    io::Error::other("This project has submodules. Sessions can’t take those along yet.")
}
pub(super) fn hidden(flag: u8) -> bool {
    flag == b'S' || flag.is_ascii_lowercase()
}

fn clean(address: &str) -> Option<String> {
    use kuvo_services::git::remote::cloneable;
    if !cloneable(address) {
        return None;
    }
    let address = address.split(['?', '#']).next()?;
    if let Some((scheme, rest)) = address.split_once("://") {
        let (host, path) = rest.split_once('/')?;
        let user = if scheme == "ssh"
            && host.split([':', '@']).next() == Some("git")
            && host.contains('@')
        {
            "git@"
        } else {
            ""
        };
        let host = host.rsplit('@').next()?;
        let result = format!("{scheme}://{user}{host}/{path}");
        cloneable(&result).then_some(result)
    } else {
        let (_, rest) = address.split_once('@')?;
        Some(format!("git@{rest}"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Setup {
    pub origin: Option<String>,
    upstream: Option<String>,
    name: Option<String>,
    email: Option<String>,
}
impl Setup {
    pub(super) fn read(git: &Git<'_>, trees: &Trees) -> io::Result<Self> {
        let get = |key: &str| git.optional(&["config", "--get", key]);
        let origin = get("remote.origin.url")?.as_deref().and_then(clean);
        let upstream = if let Some(branch) = trees
            .branch
            .as_deref()
            .and_then(|b| b.strip_prefix("refs/heads/"))
            && get(&format!("branch.{branch}.remote"))?.as_deref() == Some("origin")
        {
            get(&format!("branch.{branch}.merge"))?
        } else {
            None
        };
        Ok(Self {
            origin,
            upstream,
            name: get("user.name")?,
            email: get("user.email")?,
        })
    }
    pub(super) fn install(self, git: &Git<'_>, trees: &Trees) -> io::Result<()> {
        if let Some(origin) = self.origin.as_deref().and_then(clean) {
            git.run(&["remote", "add", "origin", &origin])?;
            if let Some(branch) = trees
                .branch
                .as_deref()
                .and_then(|b| b.strip_prefix("refs/heads/"))
                && let Some(upstream) = self.upstream.filter(|name| name.starts_with("refs/heads/"))
            {
                git.run(&["check-ref-format", &upstream])?;
                git.run(&[
                    "config",
                    "--local",
                    &format!("branch.{branch}.remote"),
                    "origin",
                ])?;
                git.run(&[
                    "config",
                    "--local",
                    &format!("branch.{branch}.merge"),
                    &upstream,
                ])?;
            }
        }
        for (key, value) in [("user.name", self.name), ("user.email", self.email)] {
            if let Some(value) = value
                && !value.is_empty()
                && git.optional(&["config", "--get", key])?.is_none()
            {
                git.run(&["config", "--local", key, &value])?;
            }
        }
        Ok(())
    }
}

/// Verify the tree the sender packed. Rebuilding it as a local Git
/// change would apply this computer's excludes, clean filters and EOL
/// conversion to files that have already been selected and hashed.
pub(super) fn received(
    folder: &Path, cache: &Path, trees: &Trees, earlier: &BTreeSet<String>,
    previous: Option<&Trees>, old: &Revisions, current: &mut Revisions,
) -> io::Result<bool> {
    let started = std::time::SystemTime::now();
    if !fs::symlink_metadata(folder)?.is_dir() || !fs::symlink_metadata(folder.join(".git"))?.is_dir() {
        return Ok(false);
    }
    let git = Git::scratch(folder, cache)?;
    if git.optional(&["symbolic-ref", "-q", "HEAD"])? != trees.branch
        || git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])? != trees.head
        || git.index_tree()? != trees.index || !git.protected()?.is_empty()
    {
        return Ok(false);
    }
    let files = git.tree(&trees.work)?;
    for before in earlier {
        if before == &trees.work { continue; }
        check_oid(before)?;
        let lost = git.run(&["diff-tree", "-r", "-z", "--no-renames", "--diff-filter=D", "--name-only",
            before, &trees.work, "--"])?;
        for name in utf8(&lost)?.split_terminator('\0') {
            if !valid(name) { return Ok(false); }
            // Replacing a directory with a file or link removes all its
            // old children. Verify the replacement below, never follow it.
            if Path::new(name).ancestors().skip(1)
                .any(|p| p.to_str().is_some_and(|n| files.contains_key(n))) { continue; }
            if super::super::live::behind_link(folder, name) { return Ok(false); }
            match fs::symlink_metadata(folder.join(name)) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                Ok(meta) if meta.is_dir() => {
                    let prefix = format!("{name}/");
                    if !files.range(prefix.clone()..).next().is_some_and(|(n, _)| n.starts_with(&prefix)) {
                        return Ok(false);
                    }
                }
                Ok(_) => return Ok(false),
            }
        }
    }
    let prior = previous.filter(|p| !old.is_empty() && p.work != trees.work)
        .map(|p| git.tree(&p.work)).transpose()?;
    let mut paths = String::new();
    let mut expected = Vec::new();
    for (name, file) in &files {
        if !valid(name) || super::super::live::behind_link(folder, name) { return Ok(false); }
        let path = folder.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        if meta.is_symlink() {
            if file.mode != "120000" { return Ok(false); }
            let to = fs::read_link(&path)?;
            let result = git.pipe(&["hash-object", "--stdin"], to.as_os_str().as_encoded_bytes(), None)?;
            if utf8(&result.stdout)?.trim() != file.digest { return Ok(false); }
            continue;
        }
        if !meta.is_file() || !cfg!(windows) && (file.mode == "120000"
            || pack::executable(&path) != (file.mode == "100755"))
        {
            return Ok(false);
        }
        let stamp = kuvo_os::files::file_stamp(&path)?;
        pack::check_file_size(name, stamp.size)?;
        let unchanged = previous.is_some() && old.get(name) == Some(&stamp)
            && prior.as_ref().unwrap_or(&files).get(name) == Some(file);
        if stamp.predates_scan(started) { current.insert(name.clone(), stamp); }
        if unchanged { continue; }
        // --stdin-paths takes one C-quoted path per line. valid() has
        // already excluded backslashes.
        paths.push('"');
        paths.push_str(&name.replace('"', "\\\"").replace('\r', "\\r").replace('\n', "\\n"));
        paths.push_str("\"\n");
        expected.push(file.digest.as_str());
    }
    if expected.is_empty() { return Ok(true); }
    let hashes = git.pipe(&["hash-object", "--no-filters", "--stdin-paths"], paths.as_bytes(), None)?;
    Ok(utf8(&hashes.stdout)?.lines().eq(expected))
}

pub(super) fn capture(
    folder: &Path,
    cache: &Path,
    disk: &Disk,
    left: &mut BTreeSet<String>,
    prior: Option<(&super::Snapshot, &super::Revisions)>,
    current: &mut super::Revisions,
) -> io::Result<Trees> {
    if !disk.git {
        return Err(io::Error::other(
            "The other computer needs Git to take this project.",
        ));
    }
    let real = Git::at(folder);
    let git_dir = PathBuf::from(real.text(&["rev-parse", "--absolute-git-dir"])?);
    for marker in [
        "MERGE_HEAD",
        "rebase-apply",
        "rebase-merge",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ] {
        if git_dir.join(marker).try_exists()? {
            return Err(io::Error::other(
                "This project is in the middle of a merge or rebase. Finish it first, then take the session along.",
            ));
        }
    }
    let branch = real.optional(&["symbolic-ref", "-q", "HEAD"])?;
    let head = real.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?;
    let flags = real.run(&["ls-files", "-v", "-z"])?;
    for line in utf8(&flags)?.split_terminator('\0') {
        if hidden(*line.as_bytes().first().ok_or_else(damaged)?) {
            left.insert(line.get(2..).ok_or_else(damaged)?.to_owned());
        }
    }
    let index_rows = real.run(&["ls-files", "--stage", "-z"])?;
    let committed = head
        .as_deref()
        .map(|id| real.tree(id))
        .transpose()?
        .unwrap_or_default();
    let git = Git::scratch(folder, cache)?;
    if utf8(&index_rows)?
        .split_terminator('\0')
        .any(|row| row.starts_with("160000 "))
    {
        return Err(submodules());
    }
    let index = git.index_tree()?;
    let staged = git.tree(&index)?;
    let mut paths = BTreeSet::new();
    for row in utf8(&index_rows)?.split_terminator('\0') {
        let (_, name) = row.split_once('\t').ok_or_else(damaged)?;
        if !left.contains(name) && (staged.contains_key(name) || !private(name)) {
            paths.insert(name.to_owned());
        }
    }
    let others = real.run(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    let ignored = real.ignored(&[":(icase,glob)**/.env", ":(icase,glob)**/.env.*"])?;
    let others = utf8(&others)?.split_terminator('\0');
    let settings = others
        .clone()
        .chain(ignored.iter().map(String::as_str))
        .filter(|name| private(name) && valid(name))
        .map(str::to_owned)
        .collect::<BTreeSet<_>>();
    for name in others.filter(|n| !private(n)) {
        if let Some(nested) = name.strip_suffix('/') {
            left.insert(nested.to_owned());
        } else {
            paths.insert(name.to_owned());
        }
    }
    // Never give Git a directory pathspec. A former leaf might now
    // contain ignored files, settings or another checkout.
    for name in paths.clone() {
        if !valid(&name) {
            return Err(damaged());
        }
        if super::super::live::behind_link(folder, &name) {
            paths.remove(&name);
            left.insert(name);
            continue;
        }
        if let Some(parent) = Path::new(&name)
            .ancestors()
            .skip(1)
            .filter(|p| !p.as_os_str().is_empty())
            .find(|p| folder.join(p).join(".git").try_exists().unwrap_or(true))
        {
            left.insert(parent.to_str().ok_or_else(damaged)?.to_owned());
            paths.remove(&name);
            continue;
        }
        match fs::symlink_metadata(folder.join(&name)) {
            // Refuse a single oversized file before Git hashes it into the private index.
            Ok(m) if m.is_file() => {
                pack::check_file_size(&name, m.len())?;
                current.insert(name.clone(), kuvo_os::files::file_stamp(&folder.join(&name))?);
            }
            Ok(m) if m.is_symlink() => {}
            Ok(m) => {
                paths.remove(&name);
                if !m.is_dir() {
                    left.insert(name);
                }
            }
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    || e.kind() == io::ErrorKind::NotADirectory =>
            {
                paths.remove(&name);
            }
            Err(_) => {
                paths.remove(&name);
                left.insert(name);
            }
        }
    }
    // Start from the previous private tree when the repository and its
    // exclusions agree. Supply only changed paths to update-index. Links
    // have no file stamp and are always read again.
    let reuse = prior.and_then(|(shot, stamps)| {
        let trees = shot.git.as_ref()?;
        (trees.head == head && trees.index == index && shot.left.iter().eq(left.union(&settings)))
            .then_some((trees.work.as_str(), stamps))
    });
    let previous = reuse.map(|(tree, _)| git.tree(tree)).transpose()?;
    let removed: BTreeSet<_> = previous.as_ref().unwrap_or(&committed)
        .keys()
        .filter(|name| !paths.contains(*name) && !protected(left, name))
        .cloned()
        .collect();
    disk.check(paths.iter().map(String::as_str))?;
    let mut names = Vec::new();
    for name in &paths {
        names.extend_from_slice(name.as_bytes());
        names.push(0);
    }
    let attrs = real
        .pipe(&["check-attr", "-z", "--stdin", "filter"], &names, None)?
        .stdout;
    for attr in utf8(&attrs)?.split_terminator('\0').skip(2).step_by(3) {
        if !matches!(attr, "unspecified" | "unset") {
            return Err(io::Error::other(if attr == "lfs" {
                "This project keeps files in Git LFS. Sessions can’t take those along yet."
            } else {
                "This project uses a Git filter. Sessions can’t take it along yet."
            }));
        }
    }
    if let Some((tree, stamps)) = reuse {
        git.run(&["read-tree", tree])?;
        names.clear();
        for path in &paths {
            if current.get(path).is_some_and(|stamp| stamps.get(path) == Some(stamp)) {
                continue;
            }
            names.extend_from_slice(path.as_bytes());
            names.push(0);
        }
    } else if let Some(head) = &head {
        git.run(&["read-tree", head])?;
    } else {
        git.run(&["read-tree", "--empty"])?;
    }
    if !removed.is_empty() {
        let mut names = Vec::new();
        for name in removed {
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        git.pipe(
            &["update-index", "--force-remove", "-z", "--stdin"],
            &names,
            None,
        )?;
    }
    // A private replacement does not undo a staged deletion. Only paths
    // hidden by the repository protect the previous entry from removal.
    left.extend(settings);
    // Give Git the exact inventory checked above. A private file created
    // during the copy must not slip in, and a staged addition may be ignored.
    if !names.is_empty() {
        git.pipe(
            &["update-index", "--add", "--remove", "-z", "--stdin"],
            &names,
            None,
        )?;
    }
    let work = git.text(&["write-tree"])?;
    // Recheck the result as well. A directory substitution during Git's
    // own read must never widen the inventory approved for this transfer.
    let result = git.tree(&work)?;
    if paths.iter().any(|p| !result.contains_key(p)) {
        return Err(damaged());
    }
    for (path, file) in result {
        if paths.contains(&path) || protected(left, &path) && committed.get(&path) == Some(&file) {
            continue;
        }
        return Err(io::Error::other(
            "The project changed while Kuvo was copying it. Try again.",
        ));
    }
    let trees = Trees {
        head,
        branch,
        index,
        work,
    };
    git.retain(&trees)?;
    for id in trees.ids() {
        disk.check(git.tree(id)?.keys().map(String::as_str))?;
    }
    if real.optional(&["symbolic-ref", "-q", "HEAD"])? != trees.branch
        || real.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])? != trees.head
        || real.run(&["ls-files", "--stage", "-z"])? != index_rows
        || real.run(&["ls-files", "-v", "-z"])? != flags
    {
        return Err(io::Error::other(
            "The project changed while Kuvo was copying it. Try again.",
        ));
    }
    Ok(trees)
}

impl Git<'_> {
    /// Lock the checked-out branch and its HEAD before deciding to
    /// commit. Git rejects an explicit second update of the same HEAD.
    pub(super) fn advance(&self, branch: &str, from: &str, to: &str) -> io::Result<()> {
        use std::io::{BufRead, BufReader};
        check_oid(from)?;
        check_oid(to)?;
        self.run(&["check-ref-format", branch])?;

        let mut child = self
            .command(&["update-ref", "--stdin"])?
            .stdin(Stdio::piped())
            .spawn()?;
        let run = (|| -> io::Result<()> {
            let mut input = child.stdin.take().ok_or_else(damaged)?;
            let mut out = BufReader::new(child.stdout.take().ok_or_else(damaged)?);
            writeln!(input, "start\nupdate {branch} {to} {from}\nprepare")?;
            for word in ["start: ok", "prepare: ok"] {
                let mut reply = String::new();
                out.read_line(&mut reply)?;
                if reply.trim() != word {
                    return Err(io::Error::other("The branch changed. Try again."));
                }
            }
            if self.text(&["symbolic-ref", "-q", "HEAD"])? != branch {
                writeln!(input, "abort")?;
                return Err(io::Error::other("The folder is on another branch now."));
            }
            writeln!(input, "commit")?;
            let mut response = String::new();
            out.read_line(&mut response)?;
            if response.trim() != "commit: ok" {
                return Err(io::Error::other("Git couldn’t advance the branch."));
            }
            Ok(())
        })();
        let status = child.wait()?;
        run?;
        if !status.success() {
            return Err(io::Error::other("Git couldn’t advance the branch."));
        }
        Ok(())
    }
}
