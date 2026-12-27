//! Read through the project's Git settings, with a private index and object directory.
//! No refs, index locks or staged blobs are created in the project we are taking along.
use super::*;
use kuvo_services::git::safe;
use std::io::Write;
use std::process::{Command, Output, Stdio};

pub(super) struct Git<'a> {
    folder: &'a Path,
    scratch: Option<(&'a Path, PathBuf)>,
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
            scratch: Some((cache, objects)),
        })
    }

    fn command(&self, args: &[&str]) -> io::Result<Command> {
        let args = safe::own_args(
            &args.iter().map(|a| a.to_string()).collect::<Vec<_>>(),
            Some(self.folder),
            Some(pack::GIT_FOR),
        )
        .map_err(io::Error::other)?;
        let mut command = Command::new(kuvo_os::git::program());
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
        if let Some((cache, objects)) = &self.scratch {
            command
                .env("GIT_INDEX_FILE", cache.join("index"))
                .env("GIT_OBJECT_DIRECTORY", cache.join("objects"))
                .env(
                    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
                    std::env::join_paths([objects]).map_err(io::Error::other)?,
                );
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
            pack::Budget::Copy.check(size)?;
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
        let (staged, work) = Self::roots(trees, prior);
        Ok(Changes {
            setup: if prior.is_none_or(|p| p.branch != trees.branch) {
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
                revs.push_str(&format!("^{id}\n"));
            }
        }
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
        })?;
        Ok(true)
    }

    pub(super) fn restore(&self, changes: &Changes, prior: Option<&Trees>) -> io::Result<()> {
        let trees = &changes.trees;
        let (index, work) = Self::roots(trees, prior);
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

    pub(super) fn filtered(&self, name: &str, bytes: &[u8]) -> io::Result<Vec<u8>> {
        let oid = self
            .pipe(&["hash-object", "-w", "--stdin"], bytes, None)?
            .stdout;
        let id = utf8(&oid)?.trim();
        check_oid(id)?;
        self.run(&["cat-file", "--filters", &format!("--path={name}"), id])
    }

    pub(super) fn index_tree(&self) -> io::Result<String> {
        let rows = Git::at(self.folder).run(&["ls-files", "--stage", "-z"])?;
        self.run(&["read-tree", "--empty"])?;
        self.pipe(&["update-index", "-z", "--index-info"], &rows, None)?;
        self.text(&["write-tree"])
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
        let args = ["index-pack", "--strict", "--stdin", "--fix-thin"];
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

pub(super) fn capture(
    folder: &Path,
    cache: &Path,
    disk: &Disk,
    left: &mut BTreeSet<String>,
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
    let mut paths: BTreeSet<_> = committed
        .keys()
        .filter(|name| !private(name))
        .cloned()
        .collect();
    let mut removed: BTreeSet<_> = committed
        .keys()
        .filter(|name| private(name))
        .cloned()
        .collect();
    for row in utf8(&index_rows)?.split_terminator('\0') {
        let (meta, name) = row.split_once('\t').ok_or_else(damaged)?;
        if meta.starts_with("160000 ") {
            return Err(submodules());
        }
        removed.remove(name);
        if left.contains(name) {
            continue;
        }
        if committed.contains_key(name) || fs::symlink_metadata(folder.join(name)).is_ok() {
            paths.insert(name.to_string());
        }
    }
    paths.retain(|name| !left.contains(name));
    let others = real.run(&["ls-files", "--others", "--exclude-standard", "-z"])?;
    for name in utf8(&others)?
        .split_terminator('\0')
        .filter(|name| !skip(name))
    {
        if let Some(nested) = name.strip_suffix('/') {
            left.insert(nested.to_owned());
            continue;
        }
        paths.insert(name.to_owned());
    }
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
    let git = Git::scratch(folder, cache)?;
    git.run(&["read-tree", "--empty"])?;
    git.pipe(&["update-index", "-z", "--index-info"], &index_rows, None)?;
    let index = git.text(&["write-tree"])?;
    if let Some(head) = &head {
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
    // Give Git the exact inventory checked above. A private file created
    // during the copy must not slip in, and a staged addition may be ignored.
    if !names.is_empty() {
        git.pipe(
            &[
                "--literal-pathspecs",
                "add",
                "-Af",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ],
            &names,
            None,
        )?;
    }
    let work = git.text(&["write-tree"])?;
    let trees = Trees {
        head,
        branch,
        index,
        work,
    };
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
