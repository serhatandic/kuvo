//! Only an earlier local departure can name a folder to receive a return.
//! The owner transfer and the landing have independent durable receipts.
pub(super) mod lifetime;
pub(super) mod placement;
use super::*;
use crate::work::placements::trip::landing::{self, Action, Landing};
use sha2::Digest;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Origin {
    pub computer: String,
    pub name: String,
    pub trip: String,
    pub project: String,
    pub directory: String,
    proof: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) placement: Option<placement::PlacementBase>,
}
impl Origin {
    #[cfg(test)]
    pub(super) fn example() -> Self {
        Self {
            computer: "x".repeat(43),
            name: "This Mac".into(),
            trip: format!("mov_{}", "x".repeat(22)),
            project: "website".into(),
            directory: "/work/website".into(),
            placement: None,
            proof: "x".repeat(32),
        }
    }
    pub(super) fn here(places: &Placements, trip: &ProjectTrip) -> io::Result<Self> {
        let view = link(places)?.reader().view();
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| damaged())?;
        Ok(Self {
            computer: encode(&view.roster.here.ok_or_else(damaged)?),
            name: view.roster.name.clone(),
            directory: trip.folder.to_str().ok_or_else(damaged)?.into(),
            project: trip
                .folder
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            trip: trip.id.clone(),
            placement: None,
            proof: hex::encode(nonce),
        })
    }
    pub(super) fn public(&self) -> Value {
        json!({"computer":self.computer,"name":self.name,"trip":self.trip})
    }
}

#[derive(Serialize, Deserialize)]
struct Outcome {
    version: u8,
    at: u64,
    state: String,
    #[serde(default)]
    quiet: bool,
    #[serde(default)]
    why: Option<String>,
}

const WEEK: u64 = 7 * 86400;

fn same_folder(folder: &Path, stamp: &str) -> io::Result<bool> {
    Ok(fs::symlink_metadata(folder)?.is_dir() && identity(folder)? == stamp)
}
pub(super) fn identity(folder: &Path) -> io::Result<String> {
    landing::identity(folder)
}
pub(super) fn original(
    home: &Path,
    origin: &Origin,
    sessions: &[String],
) -> io::Result<(PathBuf, Record)> {
    let at = root(home, &origin.trip)?;
    let kept = record(&at)?;
    if !kept.source
        || !kept.ready
        || kept.origin.as_ref() != Some(origin)
        || kept.home
        || sessions.iter().any(|id| !kept.sessions.contains(id))
    {
        return Err(damaged());
    }
    Ok((at, kept))
}

pub(super) fn receive_return(
    home: &Path,
    offer: &Offer,
    from: &str,
    archive: &Path,
) -> io::Result<()> {
    let origin = offer.origin.as_ref().ok_or_else(damaged)?;
    let (base, kept) = original(home, origin, &offer.sessions)?;
    let at = root(home, &offer.id)?;
    let _guard = guard(home, &kept)?;
    previous(home, &kept, &offer.id)?;
    let _lock = try_file_lock(&base.join(".import"))?;
    if base.join("closed").try_exists()? {
        return Err(damaged());
    }
    if !same_folder(&kept.folder, &kept.identity)? {
        return Err(changed_home());
    }
    let start = if offer.pass > 0 {
        at.join(format!("first-{}.json", offer.pass - 1))
    } else {
        base.join("base.json")
    };
    let prior: Snapshot = read(&start)?;
    let cache = base.join("base");
    let restored = offer.last && origin.placement.is_some();
    let incoming = landing::import_from(
        &kept.folder,
        &cache,
        &prior,
        archive,
        restored.then(|| base.join("original.json")).as_deref(),
    )?;
    let here = capture(&kept.folder, &cache, &Disk::default())?;
    if here.git.is_some() != incoming.git.is_some() {
        return Err(changed_home());
    }
    if offer.last {
        let before = if restored {
            let mut initial: Snapshot = read(&base.join("base.json"))?;
            let original = placement::restore(
                &kept.folder,
                &cache,
                &base.join("original.json"),
                &incoming,
                &here,
            )?;
            if initial.git.is_some() != original.git.is_some() {
                return Err(damaged());
            }
            initial.files = original.files;
            write(&base.join("base.json"), &initial)?;
            initial
        } else {
            read(&base.join("base.json"))?
        };
        let landing = Landing::new(&kept.folder, &cache, &at.join("landing"));
        landing.prepare(&before, &here, &incoming, Action::Land, from)?;
        landing.preflight()?;
    }
    write(
        &if offer.last {
            at.join("base.json")
        } else {
            at.join(format!("first-{}.json", offer.pass))
        },
        &incoming,
    )?;
    Ok(())
}

fn changed_home() -> io::Error {
    io::Error::other("The original project folder has changed. Check what’s there and try again.")
}
fn outcome(at: &Path) -> io::Result<Outcome> {
    let kept: Outcome = read(&at.join("outcome.json"))?;
    if kept.version != 1 {
        return Err(damaged());
    }
    Ok(kept)
}
fn save(at: &Path, state: &str, why: Option<String>) -> io::Result<()> {
    let previous = if at.join("outcome.json").try_exists()? {
        Some(outcome(at)?)
    } else {
        None
    };
    let time = previous
        .filter(|o| matches!(o.state.as_str(), "landed" | "undone"))
        .map_or_else(now, |o| o.at);
    write(
        &at.join("outcome.json"),
        &Outcome {
            version: 1,
            at: time,
            state: state.into(),
            quiet: false,
            why,
        },
    )
}
fn job(home: &Path, id: &str) -> io::Result<(PathBuf, PathBuf, Record, Landing)> {
    let at = root(home, id)?;
    let row = record(&at)?;
    if row.source || !row.home || !row.ready {
        return Err(damaged());
    }
    let origin = row.origin.as_ref().ok_or_else(damaged)?;
    let (base, kept) = original(home, origin, &row.sessions)?;
    if row.folder != kept.folder {
        return Err(changed_home());
    }
    let landing = Landing::new(&kept.folder, &base.join("base"), &at.join("landing"));
    Ok((at, base, kept, landing))
}
fn marker(home: &Path, kept: &Record) -> PathBuf {
    home.join("run/trips")
        .join(format!("latest-{}", kept.identity))
}
fn guard(home: &Path, kept: &Record) -> io::Result<kuvo_store::locks::FileLock> {
    if !pack::valid_id(&kept.identity) {
        return Err(damaged());
    }
    try_file_lock(&marker(home, kept).with_extension("lock"))
}
fn previous(home: &Path, kept: &Record, id: &str) -> io::Result<()> {
    let Some(bytes) = files::read(&marker(home, kept))? else {
        return Ok(());
    };
    if bytes == id.as_bytes() {
        return Ok(());
    }
    let path = root(home, utf8(&bytes)?)?;
    let prior = outcome(&path)?;
    if !matches!(prior.state.as_str(), "landed" | "undone") {
        return Err(io::Error::other(
            "Another session is bringing changes home here.",
        ));
    }
    Ok(())
}
fn land(home: &Path, id: &str, action: &str, from: &str) -> io::Result<Value> {
    let (at, base, kept, landing) = job(home, id)?;
    let _guard = guard(home, &kept)?;
    let marker = marker(home, &kept);
    let current = files::read(&marker)?;
    if action != "arrive" && current.as_deref() != Some(id.as_bytes()) {
        return Err(io::Error::other("More changes have come home since then."));
    }
    let said = if at.join("outcome.json").try_exists()? {
        Some(outcome(&at)?)
    } else {
        None
    };
    if let Some(old) = &said {
        if action == "arrive" && old.state != "landing" {
            return shown(home, id);
        }
        if matches!(old.state.as_str(), "landed" | "undone") && now().saturating_sub(old.at) >= WEEK
        {
            return Err(io::Error::other(
                "Undo is available for seven days after the session comes home.",
            ));
        }
    } else if action != "arrive" {
        return Err(damaged());
    }
    previous(home, &kept, id)?;
    if !same_folder(&kept.folder, &kept.identity).unwrap_or(false) {
        if action != "arrive" {
            return Err(changed_home());
        }
        files::write_atomic(&marker, id.as_bytes())?;
        save(&at, "waits", Some(changed_home().to_string()))?;
        return shown(home, id);
    }
    match action {
        "undo" | "putBack" => {
            let how = if action == "undo" {
                Action::Undo
            } else {
                Action::PutBack
            };
            if !said.is_some_and(|s| matches!(s.state.as_str(), "landed" | "undone")) {
                return Err(damaged());
            }
            landing.action(how)?;
            save(
                &at,
                if how == Action::Undo {
                    "undone"
                } else {
                    "landed"
                },
                None,
            )?;
        }
        "retry" | "arrive" => {
            if action == "retry" && said.is_some_and(|s| s.state != "waits") {
                return shown(home, id);
            }
            if action == "arrive" && current.as_deref() != Some(id.as_bytes()) {
                files::write_atomic(&marker, id.as_bytes())?;
            }
            save(&at, "landing", None)?;
            let result = (|| -> io::Result<()> {
                // A Git lock during recovery must reach the same retry
                // state and explanation as a lock on the first attempt.
                landing.recover()?;
                let before: Snapshot = read(&base.join("base.json"))?;
                let incoming: Snapshot = read(&at.join("base.json"))?;
                for attempt in 0..3 {
                    if let Some((_, report, true)) = landing.report()? {
                        return if report.conflicts.is_empty() {
                            Ok(())
                        } else {
                            Err(io::Error::other(
                                "You both changed the same lines. Both versions are safe.",
                            ))
                        };
                    }
                    let here = capture(&kept.folder, &base.join("base"), &Disk::default())?;
                    landing.prepare(&before, &here, &incoming, Action::Land, from)?;
                    match landing.finish() {
                        Ok(report) if report.conflicts.is_empty() => return Ok(()),
                        Ok(_) => {
                            return Err(io::Error::other(
                                "You both changed the same lines. Both versions are safe.",
                            ));
                        }
                        Err(e) if attempt == 2 => return Err(e),
                        Err(_) => landing.recover()?,
                    }
                }
                Err(changed_home())
            })();
            match result {
                Ok(()) => save(&at, "landed", None)?,
                Err(why) => save(&at, "waits", Some(why.to_string()))?,
            }
        }
        _ => return Err(damaged()),
    }
    shown(home, id)
}
fn shown(home: &Path, id: &str) -> io::Result<Value> {
    let (at, _, kept, landing) = job(home, id)?;
    let state = outcome(&at)?;
    let report = match landing.report() {
        Ok(Some((_, report, true))) => Some(report),
        Ok(_) => None,
        Err(_) if state.state == "waits" => None,
        Err(e) => return Err(e),
    };
    let counted = report.is_some();
    let report = report.unwrap_or_default();
    let current = files::read(&marker(home, &kept))?;
    if current.as_deref() != Some(id.as_bytes()) {
        return Err(damaged());
    }
    let name = kept
        .folder
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("the project");
    let count = report.files;
    let files = if count == 1 { "file" } else { "files" };
    let (title, words, action, label) = match state.state.as_str() {
        "undone" => (
            "Changes taken out.".into(),
            format!("Taken out of {name} again."),
            "putBack",
            "Put Back",
        ),
        "waits" => (
            "Your changes are safe.".into(),
            "Kuvo couldn’t bring them together yet.".into(),
            "retry",
            "Try Again",
        ),
        "landing" => (
            "Bringing the session home…".into(),
            format!("Updating {name}."),
            "",
            "",
        ),
        "landed" => {
            let words = if report.kept_index && report.uncommitted {
                format!(
                    "{count} {files} changed in {name}. Your branch and staged files stayed as they were."
                )
            } else if report.kept_index {
                format!("{count} {files} changed in {name}. Your staged files stayed as they were.")
            } else if report.uncommitted {
                format!("{count} {files} changed in {name}. Your branch stayed as it was.")
            } else if report.commits > 0 {
                format!(
                    "{} commits and {count} changed {files} in {name}.",
                    report.commits
                )
            } else {
                format!("{count} {files} changed in {name}.")
            };
            (
                if cfg!(target_os = "macos") {
                    "Back on This Mac."
                } else {
                    "Back on This PC."
                }
                .to_string(),
                words,
                "undo",
                "Undo",
            )
        }
        _ => return Err(damaged()),
    };
    let mut obj = json!({"id":id,"state":state.state,"title":title,"words":words,"quiet":state.quiet || at.join("quiet").exists(),
        "actions":[]});
    if counted {
        obj["files"] = count.into();
        obj["commits"] = report.commits.into();
    }
    if state.state == "landed" {
        let row = record(&at)?;
        obj["from"] = row.from.into();
        if let Some(stays) = row.stays
            && stays.left_count > 0
        {
            obj["stays"] = json!({"files":stays.left,"count":stays.left_count});
        }
    }
    if !action.is_empty() {
        obj["actions"] = json!([{"id":action,"label":label}]);
    }
    if let Some(why) = state.why {
        obj["why"] = why.into();
    }
    for (key, names) in [
        ("left", report.left),
        ("combined", report.combined),
        ("beside", report.beside),
    ] {
        obj[key] = json!(names.into_iter().take(20).collect::<Vec<_>>());
        while serde_json::to_vec(&obj)?.len() > 1000 {
            if obj[key].as_array_mut().and_then(Vec::pop).is_none() {
                break;
            }
        }
    }
    for field in ["/stays/files", "/left", "/beside", "/combined"] {
        while serde_json::to_vec(&obj)?.len() >= 1024 {
            if obj
                .pointer_mut(field)
                .and_then(Value::as_array_mut)
                .and_then(Vec::pop)
                .is_none()
            {
                break;
            }
        }
    }
    if serde_json::to_vec(&obj)?.len() >= 1024 {
        if obj["why"].is_string() {
            obj["why"] = "Check the project folder and try again.".into();
        }
        obj.as_object_mut().unwrap().remove("words");
    }
    Ok(obj)
}

impl Placements {
    fn pointer(&self, session: &str) -> PathBuf {
        let key = hex::encode(sha2::Sha256::digest(session.as_bytes()));
        self.home.join("run/trips").join(format!("session-{key}"))
    }
    fn current_trip(&self, session: &str) -> io::Result<Option<(String, Record)>> {
        let Some(bytes) = files::read(&self.pointer(session))? else {
            return Ok(None);
        };
        let id = String::from_utf8(bytes).map_err(|_| damaged())?;
        let at = root(&self.home, &id)?;
        let row = record(&at)?;
        if !row.ready || row.source || !row.sessions.iter().any(|s| s == session) {
            return Err(damaged());
        }
        Ok(Some((id, row)))
    }
    pub(super) fn show_trip(&self, id: &str, session: &str, row: &Record) -> io::Result<()> {
        if !row.sessions.iter().any(|s| s == session) {
            return Err(damaged());
        }
        {
            let path = self.pointer(session);
            let _guard = try_file_lock(&path.with_extension("lock"))?;
            if files::read(&path)?.as_deref() != Some(id.as_bytes()) {
                files::write_atomic(&path, id.as_bytes())?;
            }
        }
        self.told.send_modify(|n| *n = n.wrapping_add(1));
        Ok(())
    }
    pub(super) fn quiet_landing(&self, session: &str) {
        if let Ok(Some((id, row))) = self.current_trip(session)
            && row.home
            && let Ok(at) = root(&self.home, &id)
            && let Ok(state) = outcome(&at)
            && !state.quiet
            && matches!(state.state.as_str(), "landed" | "undone")
        {
            // Keep acknowledgement separate. It must never revert a concurrent Undo.
            if files::write_new(&at.join("quiet"), &[]).is_ok() {
                self.told.send_modify(|n| *n = n.wrapping_add(1));
            }
        }
    }
    fn only_trips(&self) -> impl Iterator<Item = (String, Record)> + '_ {
        fs::read_dir(self.home.join("run/trips"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(move |entry| {
                let path = entry.path();
                if path.extension()? != "json" {
                    return None;
                }
                let id = path.file_stem()?.to_str()?.to_owned();
                let item = record(&root(&self.home, &id).ok()?).ok()?;
                (!item.source && item.ready).then_some((id, item))
            })
    }
    pub(super) fn trip_at(&self, folder: &Path) -> Option<(String, Origin)> {
        let relative = folder.strip_prefix(self.home.join("run/trips")).ok()?;
        let id = relative.iter().next()?.to_str()?.to_owned();
        let at = root(&self.home, &id).ok()?;
        if at.join("work") != folder {
            return None;
        }
        let r = record(&at).ok()?;
        if r.home || !r.ready || r.source || r.folder != folder {
            return None;
        }
        Some((id, r.origin?))
    }
    pub(in crate::work::placements) fn placed_home(&self, folder: &Path) -> Option<Value> {
        Some(self.origin_at(folder)?.public())
    }
    pub(in crate::work::placements) fn trip_view(&self, session: &str) -> Option<Value> {
        let (id, kept) = self.current_trip(session).ok()??;
        let origin = kept.origin?;
        let here = link(self)
            .ok()?
            .reader()
            .view()
            .roster
            .here
            .map(|k| encode(&k))?;
        let mut project = json!({"computer":here,"directory":kept.folder});
        if kept.home {
            let state = outcome(&root(&self.home, &id).ok()?).ok()?;
            if matches!(state.state.as_str(), "landed" | "undone")
                && now().saturating_sub(state.at) >= WEEK
            {
                return None;
            }
            project["landing"] = shown(&self.home, &id).ok()?;
        } else {
            project["home"] = origin.public();
        }
        Some(project)
    }

    pub(in crate::work::placements) async fn home_action(
        &self,
        id: &str,
        action: &str,
    ) -> io::Result<Value> {
        let row = record(&root(&self.home, id)?)?;
        let from = row.from.clone();
        let engine = self.engine.get().ok_or_else(unavailable)?;
        let _folder = engine.folders().enter(&row.folder).await?;
        let (home, id, how) = (self.home.clone(), id.to_owned(), action.to_owned());
        let reply = blocking(move || land(&home, &id, &how, &from)).await?;
        self.told.send_modify(|n| *n = n.wrapping_add(1));
        if action == "undo" || action == "putBack" {
            for session in &row.sessions {
                if let Some(agent) = engine.agent_move() {
                    let words = if action == "undo" {
                        "The person undid the changes brought home. Re-read the current files before continuing."
                    } else {
                        "The person put back the changes brought home. Re-read the current files before continuing."
                    };
                    agent
                        .moved_instruction(session, words)
                        .await
                        .map_err(io::Error::other)?;
                }
            }
        }
        if action == "retry" && reply["state"] == "landed" {
            self.release(row.sessions);
        }
        Ok(reply)
    }
}

impl Placements {
    pub(super) async fn leaving_files(&self, folder: &Path) -> io::Result<Option<String>> {
        let Some((id, origin)) = self.trip_at(folder) else {
            return Ok(None);
        };
        let at = root(&self.home, &id)?;
        let folder = folder.to_owned();
        blocking(move||{
            let stage=tempfile::Builder::new().prefix("trip-").tempdir_in(&at)?;
            let path=at.join("original.json");
            let before:Snapshot=read(&if path.try_exists()?{path}else{at.join("base.json")})?;
            let after=capture(&folder,stage.path(),&Disk::default())?;
            let mut changed=BTreeSet::new();
            let mut compare=|old:&BTreeMap<String,File>,now:&BTreeMap<String,File>|{
                for path in old.keys().chain(now.keys()){
                    if old.get(path)!=now.get(path){changed.insert(path.clone());}
                }
            };
            match (&before.git,&after.git){
                (Some(a),Some(b))=>{
                    let git=Git::scratch(&folder,stage.path())?;
                    for (old,now) in [(&a.work,&b.work),(&a.index,&b.index)]{
                        if old!=now{compare(&git.tree(old)?,&git.tree(now)?);}
                    }
                }
                (None,None)=>compare(&before.files,&after.files),
                _=>return Err(changed_home()),
            }
            changed.extend(after.left_behind(&folder,stage.path())?.0);
            let mut names=changed.iter().take(2).map(|s|format!("“{s}”")).collect::<Vec<_>>().join(", ");
            if changed.len()>2{names.push_str(&format!(" and {} more",changed.len()-2));}
            let detail=if names.is_empty(){String::new()}else{format!(" Changes to {names} haven’t gone back to {}.",origin.name)};
            Ok(Some(format!("{detail} When its last session leaves, this copy stays in the trash for seven days.")))
        }).await
    }

    pub(super) async fn trip_retired(&self, session: &str) -> io::Result<()> {
        let Some(engine) = self.engine.get() else {
            return Ok(());
        };
        let Some(agent) = engine.agent_move() else {
            return Ok(());
        };
        let candidates: Vec<_> = self
            .only_trips()
            .filter(|(_, r)| !r.home && r.sessions.iter().any(|s| s == session))
            .collect();
        if candidates.is_empty() {
            return Ok(());
        }
        let live = agent.project_sessions().await?;
        for (id, old) in candidates {
            let at = root(&self.home, &id)?;
            if old.folder != at.join("work")
                || !fs::symlink_metadata(&old.folder).is_ok_and(|m| m.is_dir())
            {
                continue;
            }
            if live.iter().any(|r| {
                r.header
                    .get("location")
                    .and_then(|v| v.get("directory"))
                    .or_else(|| r.header.get("directory"))
                    .and_then(Value::as_str)
                    .is_some_and(|dir| Path::new(dir).starts_with(&old.folder))
            }) {
                continue;
            }
            let _guard = try_file_lock(&at.join(".transfer"))?;
            // Never remove a working copy behind the session owner's back.
            let now = now();
            let to = self
                .home
                .join("trash")
                .join(format!("{}-trip-{id}", now * 1000));
            files::create_private_dirs(&to)?;
            let target = to.join("work");
            if target.try_exists()? {
                return Err(damaged());
            }
            files::write_new(&at.join("retired"), now.to_string().as_bytes())?;
            files::replace_synced(&old.folder, &target)?;
        }
        Ok(())
    }
    pub(in crate::work::placements) fn landing_held(&self, session: &str) -> bool {
        match self.current_trip(session) {
            Ok(None) => false,
            Ok(Some((id, row))) if row.home => root(&self.home, &id)
                .and_then(|p| outcome(&p))
                .map_or(true, |o| {
                    matches!(o.state.as_str(), "landing" | "combining" | "waits")
                }),
            Ok(Some(_)) => false,
            Err(_) => true,
        }
    }
}
