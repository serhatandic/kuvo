//! The move receipt covers a checkout. A second receipt covers actual commits,
//! after landing, when we know which branch (if any) advanced. A lost reply
//! can be replayed against Git itself, even after the landing card has expired.
use super::*;

type Tips = BTreeMap<String, Kind>;
// Leave space for the offer and project link envelope in one peer message.
const MAX_TIPS_BYTES: usize = 24 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Branch,
    Detached,
    Stash,
    Tag,
}

impl Kind {
    fn reference(self, id: &str) -> String {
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
fn inventory(folder: &Path, base: &Trees) -> io::Result<Tips> {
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

#[derive(Serialize, Deserialize)]
struct Receipt {
    version: u8,
    back: String,
    digest: String,
}

fn digest(visit: &str, back: &str, tips: &Tips) -> io::Result<String> {
    Ok(hex::encode(sha2::Sha256::digest(serde_json::to_vec(&(
        visit, back, tips,
    ))?)))
}

pub(super) fn outstanding(at: &Path, folder: &Path, base: &Trees) -> io::Result<bool> {
    let tips = inventory(folder, base)?;
    if tips.is_empty() {
        return Ok(false);
    }
    let Some(saved) = files::read_json::<Receipt>(&at.join("commits.json"))? else {
        return Ok(true);
    };
    let visit = at
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(damaged)?;
    let origin = record(at)?.origin.ok_or_else(damaged)?;
    Ok(saved.version != 1
        || !matches!(Point::at(at, &origin)?, Point::Returned(id) if id == saved.back)
        || saved.digest != digest(visit, &saved.back, &tips)?)
}

#[derive(Serialize, Deserialize)]
struct Request {
    trip: String,
    proof: String,
    visit: String,
    back: String,
    tips: Tips,
    #[serde(skip_serializing_if = "Option::is_none")]
    pack: Option<pack::Built>,
}

// Only the extra histories go on the wire. HEAD and the departure have
// already arrived in the ordinary passes, even for a divergent branch.
fn offer(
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
    for head in [base.head, accepted.head].into_iter().flatten() {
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

fn missing(real: &Git<'_>, tips: &Tips) -> io::Result<Tips> {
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

fn publish(folder: &Path, cache: &Path, tips: &Tips, incoming: Option<&Path>) -> io::Result<()> {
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

// A stop between the original and the last visitor cannot authorize
// publication at home. Carry just its recovery location through later hops.
#[derive(Serialize, Deserialize)]
struct Left {
    version: u8,
    visit: Option<String>,
    earlier: BTreeMap<String, String>,
    late: bool,
}

impl Left {
    fn read(at: &Path) -> io::Result<Self> {
        let left = files::read_json::<Self>(&at.join("commits-left"))?.unwrap_or_else(|| Self {
            version: 1,
            visit: None,
            earlier: BTreeMap::new(),
            late: false,
        });
        if left.version != 1 {
            return Err(damaged());
        }
        Ok(left)
    }
    fn save(&self, at: &Path) -> io::Result<()> {
        let file = at.join("commits-left");
        if self.visit.is_none() && self.earlier.is_empty() {
            if file.try_exists()? {
                files::remove_file_synced(&file)?;
            }
            return Ok(());
        }
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > 1024 {
            return Err(damaged());
        }
        files::write_atomic_confirmed(&file, &bytes)
    }
}

pub(in crate::work::placements::trip::transfer) fn notice(
    at: &Path,
    row: &Record,
    ask: &Value,
) -> io::Result<()> {
    let mut left = Left {
        version: 1,
        visit: None,
        earlier: BTreeMap::new(),
        late: false,
    };
    if let Some(earlier) = ask.get("earlierVisits") {
        left.earlier = serde_json::from_value(earlier.clone())?;
        for id in left.earlier.keys() {
            root(at, id)?;
        }
    }
    if let Some(visit) = ask["visit"].as_str() {
        root(at, visit)?;
        if row.home {
            left.visit = Some(visit.to_owned());
        } else {
            left.earlier.insert(visit.to_owned(), row.from.clone());
        }
    }
    left.save(at)
}

pub(super) fn clear(at: &Path, visit: &str) -> io::Result<()> {
    let mut left = Left::read(at)?;
    if left.visit.as_deref() == Some(visit) {
        left.visit = None;
        left.save(at)?;
    }
    Ok(())
}

pub(super) fn late(at: &Path, pending: bool) -> io::Result<()> {
    let mut left = Left::read(at)?;
    if left.visit.is_some() && left.late != pending {
        left.late = pending;
        left.save(at)?;
    }
    Ok(())
}

pub(super) fn line(at: &Path) -> io::Result<Option<String>> {
    let mut left = Left::read(at)?;
    if let Some(visit) = left.visit {
        left.earlier.insert(visit, record(at)?.from);
    }
    let mut locations = Vec::new();
    for (id, name) in left.earlier {
        root(at, &id)?;
        locations.push(format!("~/.kuvo-code/run/trips/{id}/work on {name}"));
    }
    Ok((!locations.is_empty()).then(|| {
        format!(
            "Open {} for the remaining commits.",
            locations.join(" and ")
        )
    }))
}

pub(in crate::work::placements::trip::transfer) fn describe(
    ask: &mut Value,
    folder: &Path,
    returning: bool,
) -> io::Result<()> {
    let at = folder.parent().ok_or_else(damaged)?;
    let prior = Left::read(at)?;
    if !prior.earlier.is_empty() {
        ask["earlierVisits"] = json!(prior.earlier);
    }
    if pending(folder, returning).unwrap_or(true) {
        ask["visit"] = at
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?
            .into();
    }
    Ok(())
}

fn pending(folder: &Path, returning: bool) -> io::Result<bool> {
    let at = folder.parent().ok_or_else(damaged)?;
    let Some(base) = read::<Snapshot>(&at.join("base.json"))?.git else {
        return Ok(false);
    };
    let mut tips = inventory(folder, &base)?;
    if !returning
        && let Some(head) =
            Git::at(folder).optional(&["rev-parse", "--verify", "--quiet", "HEAD"])?
    {
        tips.remove(&head);
    }
    Ok(!tips.is_empty())
}

// COMPAT(2027-04-01): a 0.8.0 visitor has no separate receipt and may retire
// an apparent fast-forward. Preserve a divergent incoming tip here too.
pub(super) fn keep_head(at: &Path, folder: &Path, cache: &Path) -> io::Result<()> {
    let Some(git) = read::<Snapshot>(&at.join("base.json"))?.git else {
        return Ok(());
    };
    if let Some(head) = git.head {
        let kind = if git.branch.is_some() {
            Kind::Branch
        } else {
            Kind::Detached
        };
        publish(folder, cache, &Tips::from([(head, kind)]), None)?;
    }
    Ok(())
}

impl Placements {
    // If the original folder was unavailable at the switch, the visitor
    // didn't get an accepted comparison. Try Again can supply it later.
    pub(super) fn send_late_acceptance(&self, id: &str, row: &Record) -> io::Result<()> {
        let at = root(&self.home, id)?;
        if !row.home || row.source || !at.join("admitted").is_file() || !Left::read(&at)?.late {
            return Ok(());
        }
        let (base, kept) = original(&self.home, row.origin.as_ref().ok_or_else(damaged)?)?;
        let peer = decode_exact(&row.peer).ok_or_else(damaged)?;
        let link = link(self)?.clone();
        if !returned(&base, id).is_file() || !link.reachable(&peer) {
            return Ok(());
        }
        let home = self.home.clone();
        let ask = json!({"tripAccepted":id});
        tokio::spawn(async move {
            if link
                .ask(peer, ask, Duration::from_secs(15))
                .await
                .is_ok_and(|r| r == true)
                && let Ok(_lock) = guard(&home, &kept)
            {
                let _ = late(&at, false);
            }
        });
        Ok(())
    }

    pub(in crate::work::placements::trip::transfer) fn late_acceptance(
        &self,
        peer: &str,
        id: &str,
    ) -> io::Result<Value> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        let (visit, origin) = self.trip_at(&row.folder).ok_or_else(damaged)?;
        if !at.join("admitted").is_file()
            || origin.computer != peer
            || row.origin.as_ref() != Some(&origin)
        {
            return Err(damaged());
        }
        self.accepted(peer, id)?;
        let at = root(&self.home, &visit)?;
        if matches!(Point::at(&at, &origin)?, Point::Returned(back) if back == id) {
            let old = record(&at)?;
            let places = self.clone();
            tokio::spawn(async move {
                let _ = places.finish_visit(visit, old, Finish::Moved).await;
            });
        }
        Ok(json!(true))
    }

    pub(super) async fn return_commits(&self, at: &Path, row: &Record) -> io::Result<()> {
        let origin = row.origin.as_ref().ok_or_else(damaged)?;
        let Point::Returned(back) = Point::at(at, origin)? else {
            return Ok(());
        };
        let key = decode_exact(&origin.computer).ok_or_else(damaged)?;
        let link = link(self)?;
        let (home, local, peer, stamp) = (
            self.home.clone(),
            at.to_owned(),
            origin.computer.clone(),
            row.identity.clone(),
        );
        let visit = at
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(damaged)?
            .to_owned();
        let (trip, proof) = (origin.trip.clone(), origin.proof.clone());
        let request = blocking(move || {
            let folder = local.join("work");
            if !same_folder(&folder, &stamp)? {
                return Err(damaged());
            }
            let Some(base) = read::<Snapshot>(&local.join("base.json"))?.git else {
                return Ok(None);
            };
            let tips = inventory(&folder, &base)?;
            if tips.is_empty() || serde_json::to_vec(&tips)?.len() > MAX_TIPS_BYTES {
                return Ok(None);
            }
            if let Some(saved) = files::read_json::<Receipt>(&local.join("commits.json"))?
                && saved.version == 1
                && saved.back == back
                && saved.digest == digest(&visit, &back, &tips)?
            {
                return Ok(None);
            }
            let pack = offer(&home, &local, &back, &tips, &peer)?;
            Ok(Some(Request {
                trip,
                proof,
                visit,
                back,
                tips,
                pack,
            }))
        })
        .await?;
        let Some(request) = request else {
            return Ok(());
        };
        let digest = digest(&request.visit, &request.back, &request.tips)?;
        let reply = link
            .ask(
                key,
                json!({"tripCommits":request}),
                Duration::from_secs(600),
            )
            .await
            .map_err(refused)?;
        if reply["confirmed"] != digest {
            return Err(damaged());
        }
        files::write_atomic_confirmed(
            &at.join("commits.json"),
            &serde_json::to_vec(&Receipt {
                version: 1,
                back: request.back,
                digest,
            })?,
        )
    }

    pub(in crate::work::placements::trip::transfer) async fn receive_commits(
        &self,
        from: ComputerKey,
        value: &Value,
    ) -> io::Result<Value> {
        let request: Request = serde_json::from_value(value.clone())?;
        if request.tips.is_empty() || serde_json::to_vec(&request.tips)?.len() > MAX_TIPS_BYTES {
            return Err(damaged());
        }
        let base = root(&self.home, &request.trip)?;
        let at = root(&self.home, &request.back)?;
        root(&self.home, &request.visit)?;
        let kept = record(&base)?;
        let origin = kept.origin.as_ref().ok_or_else(damaged)?;
        if !kept.ready
            || !kept.source
            || kept.home
            || request.trip != origin.trip
            || request.proof != origin.proof
            || !returned(&base, &request.back).is_file()
            || base.join("closed").try_exists()?
        {
            return Err(damaged());
        }
        // A descendant can return directly. While the card exists, check
        // its peer too. After expiry only a direct visitor can recover.
        let card = at.with_extension("json").try_exists()?;
        if card {
            let row = record(&at)?;
            if row.source
                || !row.home
                || !row.ready
                || row.peer != encode(&from)
                || row.origin != kept.origin
                || !at.join("admitted").is_file()
            {
                return Err(damaged());
            }
        } else if kept.peer != encode(&from) || request.visit != request.trip {
            return Err(damaged());
        }
        if !same_folder(&kept.folder, &kept.identity)? || !kept.folder.join(".git").try_exists()? {
            return Err(changed_home());
        }
        let _folder = self
            .engine
            .get()
            .ok_or_else(unavailable)?
            .folders()
            .enter(&kept.folder)
            .await?;
        let mut pack = None;
        if let Some(built) = &request.pack {
            built.check()?;
            let (dir, tips) = (kept.folder.clone(), request.tips.clone());
            if blocking(move || Ok(!missing(&Git::at(&dir), &tips)?.is_empty())).await? {
                let _awake = kuvo_os::rental::enter().map_err(|_| unavailable())?;
                pack::check_room(&base, built.size * 3)?;
                let parts = self.home.join("run/trips/parts").join(&built.id);
                files::create_private_dirs(&parts)?;
                let lock = try_file_lock(&parts.join(".pull"))?;
                let path = self
                    .pull_into(link(self)?, from, &parts, built, |_, _| {})
                    .await
                    .map_err(|_| unavailable())?;
                pack = Some((path, lock));
            }
        }
        let home = self.home.clone();
        let digest = digest(&request.visit, &request.back, &request.tips)?;
        blocking(move || {
            let _guard = write_guard(&home, &kept)?;
            let _lock = try_file_lock(&base.join(".import"))?;
            start::check(&base, &kept)?;
            if base.join("closed").try_exists()? || !same_folder(&kept.folder, &kept.identity)? {
                return Err(changed_home());
            }
            publish(
                &kept.folder,
                &base.join("base"),
                &request.tips,
                pack.as_ref().map(|(p, _)| p.as_path()),
            )?;
            if !same_folder(&kept.folder, &kept.identity)? {
                return Err(changed_home());
            }
            if card {
                clear(&at, &request.visit)?;
            }
            Ok(())
        })
        .await?;
        self.told.send_modify(|n| *n = n.wrapping_add(1));
        Ok(json!({"confirmed":digest}))
    }
}

#[cfg(test)]
mod tests;
