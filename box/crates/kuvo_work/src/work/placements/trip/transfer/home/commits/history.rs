//! Work on the visiting repository and publish only missing commits at home.
//! All history checks use Git objects. No checkout or existing ref is changed.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    Branch,
    Detached,
    Stash,
    Tag,
}

impl Kind {
    pub(super) fn reference(self, id: &str) -> String {
        let kind = match self {
            Self::Branch => "branch",
            Self::Detached => "detached",
            Self::Stash => "stash",
            Self::Tag => "tag",
        };
        format!("refs/heads/kuvo/visit/{kind}-{}", &id[..12])
    }
}

// The names don't cross the link. A branch, a tag and a stash pointing
// at the same commit need only one durable name.
pub(super) fn inventory(folder: &Path, base: &Trees) -> io::Result<Tips> {
    let git = Git::at(folder);
    let mut tips = Tips::new();
    let refs = git.text(&[
        "for-each-ref",
        "--format=%(refname) %(objecttype) %(objectname)",
    ])?;
    for line in refs.lines() {
        let mut fields = line.split_whitespace();
        let name = fields.next().ok_or_else(damaged)?;
        let kind = fields.next().ok_or_else(damaged)?;
        let oid = fields.next().ok_or_else(damaged)?;
        git::check_oid(oid)?;
        if name.starts_with("refs/remotes/") {
            continue;
        }
        let id = match kind {
            "commit" => oid.to_owned(),
            "tag" => git.text(&["rev-parse", "--verify", &format!("{oid}^{{commit}}")])?,
            _ => return Err(damaged()),
        };
        tips.insert(
            id,
            if name.starts_with("refs/tags/") {
                Kind::Tag
            } else {
                Kind::Branch
            },
        );
    }
    if let Some(head) = git.optional(&["rev-parse", "--verify", "--quiet", "HEAD"])? {
        if git.optional(&["symbolic-ref", "-q", "HEAD"])?.is_none() {
            tips.insert(head, Kind::Detached);
        } else {
            tips.entry(head).or_insert(Kind::Branch);
        }
    } else if git.optional(&["symbolic-ref", "-q", "HEAD"])?.is_none() {
        return Err(damaged());
    }
    // stash@{1} and older are not refs. Ordinary reflogs (amend, rebase,
    // leaving a detached checkout) intentionally don't constitute new work.
    for id in git.text(&["stash", "list", "--format=%H"])?.lines() {
        tips.insert(id.to_owned(), Kind::Stash);
    }
    let mut input = revisions(&tips)?;
    if let Some(head) = &base.head {
        git::check_oid(head)?;
        input.push_str(&format!("^{head}\n"));
    }
    let delta = git.pipe(
        &["rev-list", "--not", "--remotes", "--stdin"],
        input.as_bytes(),
        None,
    )?;
    let new: BTreeSet<_> = utf8(&delta.stdout)?.lines().collect();
    tips.retain(|id, _| new.contains(id.as_str()));
    Ok(tips)
}

fn revisions(tips: &Tips) -> io::Result<String> {
    let mut input = String::new();
    for id in tips.keys() {
        git::check_oid(id)?;
        input.push_str(id);
        input.push('\n');
    }
    Ok(input)
}

// Only the extra histories go on the wire. HEAD and the departure have
// already arrived in the ordinary passes, even for a divergent branch.
pub(super) fn offer(
    home: &Path,
    at: &Path,
    back: &str,
    tips: &Tips,
    peer: &str,
) -> io::Result<Option<pack::Built>> {
    let folder = at.join("work");
    let git = Git::at(&folder);
    let accepted = read::<Snapshot>(&returned(at, back))?
        .git
        .ok_or_else(damaged)?;
    let base = read::<Snapshot>(&at.join("base.json"))?
        .git
        .ok_or_else(damaged)?;
    if tips.keys().all(|id| Some(id) == accepted.head.as_ref()) {
        return Ok(None);
    }
    let mut input = revisions(tips)?;
    for head in [comparison(at, &base)?.head, accepted.head]
        .into_iter()
        .flatten()
    {
        git::check_oid(&head)?;
        input.push_str(&format!("^{head}\n"));
    }
    let commits = git.pipe(&["rev-list", "--stdin"], input.as_bytes(), None)?;
    if commits.stdout.is_empty() {
        return Ok(None);
    }
    // Extra histories may have their own attributes, submodules or stash
    // parents with untracked settings. Never check one out to inspect it.
    let cache = at.join("base");
    let scratch = Git::scratch(&folder, &cache)?;
    let objects = git.pipe(
        &["rev-list", "--objects", "--no-object-names", "--stdin"],
        input.as_bytes(),
        None,
    )?;
    let sizes = git.pipe(
        &["cat-file", "--batch-check=%(objectsize)"],
        &objects.stdout,
        None,
    )?;
    let mut total = 0u64;
    for size in utf8(&sizes.stdout)?.lines() {
        total = total.saturating_add(size.parse::<u64>().map_err(|_| damaged())?);
        pack::check_size(total)?;
    }
    pack::check_room(at, total)?;
    for commit in utf8(&commits.stdout)?.lines() {
        let files = git.tree(commit)?;
        let mut names = Vec::new();
        for name in files.keys() {
            if private(name) {
                return Err(damaged());
            }
            names.extend_from_slice(name.as_bytes());
            names.push(0);
        }
        scratch.run(&["read-tree", commit])?;
        let attrs = scratch.pipe(
            &["check-attr", "--cached", "-z", "--stdin", "filter"],
            &names,
            None,
        )?;
        if utf8(&attrs.stdout)?
            .split_terminator('\0')
            .skip(2)
            .step_by(3)
            .any(|attr| !matches!(attr, "unspecified" | "unset"))
        {
            return Err(damaged());
        }
    }
    let path = scratch.index_path()?.with_file_name("history");
    git.pack_revisions(&input, &path)?;
    let size = fs::metadata(&path)?.len();
    pack::check_size(size)?;
    let id = pack::digest_of(&path)?;
    let dest = pack::pack_path(home, &id);
    files::create_private_dirs(dest.parent().ok_or_else(damaged)?)?;
    files::replace_synced(&path, &dest)?;
    files::write_atomic(&pack::recipient(home, &id, peer), &[])?;
    Ok(Some(pack::Built { id, size }))
}

pub(super) fn missing(real: &Git<'_>, tips: &Tips) -> io::Result<Tips> {
    let mut missing = Tips::new();
    for (id, kind) in tips {
        git::check_oid(id)?;
        if real.run(&["cat-file", "-e", id]).is_err()
            || real
                .run(&[
                    "for-each-ref",
                    "--count=1",
                    "--format=%(refname)",
                    &format!("--contains={id}"),
                    "refs/heads",
                    "refs/tags",
                    "refs/remotes",
                ])?
                .is_empty()
        {
            missing.insert(id.clone(), *kind);
        }
    }
    Ok(missing)
}

pub(super) fn publish(
    folder: &Path,
    cache: &Path,
    tips: &Tips,
    incoming: Option<&Path>,
) -> io::Result<()> {
    let real = Git::at(folder);
    let needed = missing(&real, tips)?;
    if !needed.is_empty() {
        let git = Git::scratch(folder, cache)?;
        if let Some(path) = incoming {
            git.import(path)?;
        }
        let mut input = revisions(&needed)?;
        for id in real
            .text(&["for-each-ref", "--format=%(objectname)"])?
            .lines()
        {
            git::check_oid(id)?;
            input.push_str(&format!("^{id}\n"));
        }
        let pack = git.index_path()?.with_file_name("commits");
        git.pack_revisions(&input, &pack)?;
        let size = fs::metadata(&pack)?.len();
        pack::check_size(size)?;
        pack::check_room(folder, size * 2)?;
        real.import(&pack)?;
        let worktrees = real.text(&["worktree", "list", "--porcelain"])?;
        let mut create = String::new();
        for (id, kind) in needed {
            let name = kind.reference(&id);
            if worktrees
                .lines()
                .any(|s| s.strip_prefix("branch ") == Some(&name))
            {
                return Err(damaged());
            }
            create.push_str(&format!("create {name} {id}\n"));
        }
        // A transaction of creates also refuses a collision that happened
        // during import. No ref is followed, advanced, removed or checked out.
        real.pipe(
            &[
                "-c",
                "core.fsync=committed",
                "update-ref",
                "--no-deref",
                "--stdin",
            ],
            create.as_bytes(),
            None,
        )?;
    }
    // Only the actual repository counts. The private store expires.
    let objects = real.pipe(
        &[
            "rev-list",
            "--objects",
            "--no-object-names",
            "--missing=print",
            "--stdin",
        ],
        revisions(tips)?.as_bytes(),
        None,
    )?;
    if objects.stdout.contains(&b'?') || !missing(&real, tips)?.is_empty() {
        return Err(damaged());
    }
    Ok(())
}
