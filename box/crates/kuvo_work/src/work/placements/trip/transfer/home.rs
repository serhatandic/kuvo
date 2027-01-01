//! Only an earlier local departure can name a folder to receive a return.
//! The owner transfer and the landing have independent durable receipts.
mod combine;
pub(super) mod commits;
pub(super) mod lifetime;
pub(super) mod notice;
mod recovery;
use super::*;
use crate::work::placements::trip::landing::{self, Action, Landing, Phase, Resolution, State};
use sha2::Digest;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Origin {
    pub computer: String,
    pub name: String,
    pub trip: String,
    pub project: String,
    pub directory: String,
    proof: String,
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
            proof: hex::encode(nonce),
        })
    }
    pub(super) fn public(&self) -> Value {
        json!({"computer":self.computer,"name":self.name,"trip":self.trip})
    }
}

struct Outcome {
    at: u64,
    state: &'static str,
    why: Option<String>,
    phase: Phase,
}
const WEEK: u64 = 7 * 86400;

pub(super) fn same_folder(folder: &Path, stamp: &str) -> io::Result<bool> {
    Ok(fs::symlink_metadata(folder)?.is_dir() && identity(folder)? == stamp)
}
pub(super) fn identity(folder: &Path) -> io::Result<String> {
    landing::identity(folder)
}
pub(super) fn original(home: &Path, origin: &Origin) -> io::Result<(PathBuf, Record)> {
    let at = root(home, &origin.trip)?;
    let kept = record(&at)?;
    if !kept.source || !kept.ready || kept.origin.as_ref() != Some(origin) || kept.home {
        return Err(damaged());
    }
    Ok((at, kept))
}

// Returning files are still in the private cache. The external folder
// has its own revision list so later edits at home enter the comparison.
#[derive(Serialize, Deserialize)]
struct HomeRevisions {
    here: Snapshot,
    local: Revisions,
    incoming: Revisions,
}

fn revisions(at: &Path) -> io::Result<Option<HomeRevisions>> {
    let Some(pass) = latest_pass(at) else { return Ok(None) };
    files::read_json(&at.join(format!("revisions-{pass}.json")))
}

pub(super) fn receive_return(home: &Path, offer: &Offer, from: &str, archive: &Path) -> io::Result<()> {
    let origin = offer.origin.as_ref().ok_or_else(damaged)?;
    let (base, kept) = original(home, origin)?;
    start::check(&base, &kept)?;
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
    let point = offer.basis.as_deref().unwrap_or(&origin.trip);
    let comparison = comparison_path(&base, point)?;
    let start = if offer.pass > 0 { at.join(format!("first-{}.json", offer.pass - 1)) } else { comparison.clone() };
    let prior: Snapshot = read(&start)?;
    let cache = base.join("base");
    let incoming = landing::import(&kept.folder, &cache, &prior, archive)?;
    if offer.last {
        let previous = revisions(&at)?;
        let mut local = Revisions::new();
        let here = capture_pass(&kept.folder, &cache, &Disk::default(),
            previous.as_ref().map(|r| (&r.here, &r.local)), &mut local)?;
        if here.git.is_some() != incoming.git.is_some() {
            return Err(changed_home());
        }
        let before = read(&comparison)?;
        let landing = Landing::new(&kept.folder, &cache, &at.join("landing"));
        landing.prepare(&before, &here, &incoming, Action::Land, from)?;
        landing.preflight()?;
        write(&at.join("base.json"), &incoming)?;
        seal(&at, &comparison, point)?;
        let checked = check_content(&base, incoming, previous.as_ref())?;
        write(&at.join(format!("revisions-{}.json", offer.pass)),
            &HomeRevisions { here, local, incoming: checked })?;
    } else {
        write(&at.join(format!("first-{}.json", offer.pass)), &incoming)?;
    }
    Ok(())
}

fn changed_home() -> io::Error {
    io::Error::other("The original project folder has changed. Check what’s there and try again.")
}
fn journal(at: &Path) -> io::Result<State> {
    let mut state = State::read(&at.join("landing"))?.ok_or_else(damaged)?;
    // Only the worker has an exclusive lock. Two readers checking an
    // interrupted turn must not mistake each other for its worker.
    if matches!(state.result, Resolution::Combining { .. })
        && kuvo_store::locks::try_shared_file_lock(&at.join("combine.lock")).is_ok()
    {
        state.result = Resolution::Wait(combine::stopped().to_string());
    }
    Ok(state)
}
fn outcome(at: &Path) -> io::Result<Outcome> {
    let s = journal(at)?;
    let (state, why) = match s.result {
        Resolution::Pending => ("landing", None),
        Resolution::ToCombine | Resolution::Combining { .. } => ("combining", None),
        Resolution::Released => return Err(damaged()),
        Resolution::Wait(why) => ("waits", Some(why)),
        Resolution::Accepted if s.action == Action::Undo => ("undone", None),
        Resolution::Accepted => ("landed", None),
        Resolution::Separate { ready: true, .. } => ("separate", None),
        Resolution::Separate { .. } => ("waits", Some("Finish putting the session in its new folder.".into())),
    };
    Ok(Outcome { at: s.at, state, why, phase: s.phase })
}
fn resolve(at: &Path, result: Resolution) -> io::Result<()> {
    let mut s = journal(at)?;
    if matches!(result, Resolution::ToCombine)
        || matches!(result, Resolution::Accepted | Resolution::Released) && (s.at == 0 || s.action == Action::Land)
    {
        s.at = now();
    }
    s.result = result;
    s.write(&at.join("landing"))
}
pub(super) fn stamp(home: &Path, folder: &Path) -> io::Result<String> {
    let stamp = identity(folder)?;
    if folder.starts_with(home.join("run/trips")) && visit(home, folder).is_none() {
        return Err(io::Error::other(format!(
            "The project folder is no longer at {}. Check where it was moved.",
            folder.display()
        )));
    }
    Ok(stamp)
}
pub(super) fn visit(home: &Path, folder: &Path) -> Option<(String, Origin)> {
    let relative = folder.strip_prefix(home.join("run/trips")).ok()?;
    let id = relative.iter().next()?.to_str()?.to_owned();
    let at = root(home, &id).ok()?;
    if at.join("work") != folder || at.join("retired").try_exists().ok()? {
        return None;
    }
    let r = record(&at).ok()?;
    if r.home || !r.ready || r.source || r.folder != folder || !same_folder(folder, &r.identity).unwrap_or(false) {
        return None;
    }
    Some((id, r.origin?))
}

// Both ends keep the same sent snapshot. Home needs it to compare future
// returns. The visitor needs it when a later exclusion hides a previous edit.
pub(super) fn remember(at: &Path, accepted: &Path) -> io::Result<()> {
    let temp = tempfile::Builder::new().prefix("trip-").tempdir_in(at)?;
    let next = temp.path().join("next");
    files::link_synced(&at.join("base.json"), &next)?;
    files::replace_synced(&next, accepted)
}
pub(super) fn returned(at: &Path, id: &str) -> PathBuf {
    at.join(format!("accepted-{id}.json"))
}
// Pin the comparison point for both passes. A child inherits it at
// departure and later returns from either folder advance independently.
#[derive(Serialize, Deserialize)]
pub(super) enum Point {
    Departure(String),
    Inherited(String),
    Returned(String),
}
impl Point {
    pub(super) fn id(&self) -> &str {
        match self {
            Self::Departure(s) | Self::Inherited(s) | Self::Returned(s) => s,
        }
    }
    pub(super) fn at(at: &Path, origin: &Origin) -> io::Result<Self> {
        let point: Self = read(&at.join("visitor"))?;
        if matches!(&point, Self::Departure(id) if id != &origin.trip) {
            return Err(damaged());
        }
        root(at, point.id())?;
        Ok(point)
    }
    pub(super) fn snapshot(&self, at: &Path, carry: bool) -> io::Result<Snapshot> {
        read(&match self {
            Self::Returned(id) => returned(at, id),
            Self::Inherited(_) if !carry => at.join("original.json"),
            _ => at.join("base.json"),
        })
    }
}
fn comparison_path(base: &Path, point: &str) -> io::Result<PathBuf> {
    root(base, point)?;
    Ok(if base.ends_with(point) { base.join("base.json") } else { returned(base, point) })
}
fn seal(at: &Path, comparison: &Path, point: &str) -> io::Result<()> {
    write(&at.join("visitor"), &(point, pack::digest_of(comparison)?, pack::digest_of(&at.join("base.json"))?))
}
fn inputs(base: &Path, at: &Path) -> io::Result<PathBuf> {
    let (point, before, after): (String, String, String) = read(&at.join("visitor"))?;
    let file = comparison_path(base, &point)?;
    if pack::digest_of(&file)? != before || pack::digest_of(&at.join("base.json"))? != after {
        return Err(damaged());
    }
    Ok(file)
}
// The JSON seal protects the inventory. Check its private content at
// admission and again on failure, never on a card read or a hold check.
fn content(base: &Path, at: &Path) -> io::Result<()> {
    check_content(base, read(&at.join("base.json"))?, revisions(at)?.as_ref()).map(drop)
}

fn check_content(base: &Path, incoming: Snapshot, previous: Option<&HomeRevisions>) -> io::Result<Revisions> {
    let cache = base.join("base");
    let started = std::time::SystemTime::now();
    let mut checked = Revisions::new();
    if let Some(trees) = incoming.git {
        let git = Git::plain(&cache, &cache)?;
        let mut args = vec!["rev-list", "--objects", "--no-object-names", "--missing=print"];
        for id in trees.ids() {
            git::check_oid(id)?;
            args.push(id);
        }
        if git.run(&args)?.contains(&b'?') {
            return Err(damaged());
        }
    } else {
        for file in incoming.files.values() {
            if !pack::valid_id(&file.digest) { return Err(damaged()); }
            if checked.contains_key(&file.digest) { continue; }
            let path = cache.join(&file.digest);
            let stamp = kuvo_os::files::file_stamp(&path)?;
            if previous.and_then(|r| r.incoming.get(&file.digest)) != Some(&stamp)
                && !pack::verified(&path, &file.digest)?
            {
                return Err(damaged());
            }
            if stamp.predates_scan(started) {
                checked.insert(file.digest.clone(), stamp);
            }
        }
    }
    Ok(checked)
}
fn job(home: &Path, id: &str) -> io::Result<(PathBuf, PathBuf, Record, Landing)> {
    let at = root(home, id)?;
    let row = record(&at)?;
    if row.source || !row.home || !row.ready {
        return Err(damaged());
    }
    let origin = row.origin.as_ref().ok_or_else(damaged)?;
    let (base, kept) = original(home, origin)?;
    if row.folder != kept.folder {
        return Err(changed_home());
    }
    let landing = Landing::new(&kept.folder, &base.join("base"), &at.join("landing"));
    Ok((at, base, kept, landing))
}
pub(super) fn verify_return(home: &Path, id: &str) -> io::Result<()> {
    let (at, base, _, _) = job(home, id)?;
    inputs(&base, &at)?;
    content(&base, &at)
}

pub(super) fn preflight(home: &Path, id: &str) -> io::Result<()> {
    let (at, base, kept, landing) = job(home, id)?;
    let _guard = guard(home, &kept)?;
    previous(home, &kept, id)?;
    inputs(&base, &at)?;
    landing.preflight()
}
pub(super) fn transient(e: &io::Error) -> bool {
    !matches!(
        e.kind(),
        io::ErrorKind::NotFound
            | io::ErrorKind::InvalidData
            | io::ErrorKind::UnexpectedEof
            | io::ErrorKind::InvalidInput
    ) && (e.kind() != io::ErrorKind::Other || e.raw_os_error().is_some())
}
// The decision has already been made. Only a failure to save the
// outcome can delay acknowledgement. Missing evidence cannot authorize
// a checkout, or keep a conversation waiting on a repair that can't run.
pub(super) fn interrupted(at: &Path, e: io::Error) -> io::Result<Value> {
    match journal(at) {
        Ok(s) if matches!(s.result, Resolution::Pending | Resolution::Wait(_)) => {
            resolve(at, if transient(&e) { Resolution::Wait(e.to_string()) } else { Resolution::Released })?;
        }
        Err(err) if transient(&err) => return Err(err),
        _ => {}
    }
    Ok(Value::Null)
}
fn marker(home: &Path, kept: &Record) -> PathBuf {
    home.join("run/trips")
        .join(format!("latest-{}", kept.identity))
}
fn guard_path(home: &Path, kept: &Record) -> io::Result<PathBuf> {
    if !pack::valid_id(&kept.identity) {
        return Err(damaged());
    }
    Ok(marker(home, kept).with_extension("lock"))
}
fn guard(home: &Path, kept: &Record) -> io::Result<kuvo_store::locks::FileLock> {
    try_file_lock(&guard_path(home, kept)?)
}
// An action can see a new card while its writer is still syncing the
// record. These two writers run off the async threads and can wait for it.
fn write_guard(home: &Path, kept: &Record) -> io::Result<kuvo_store::locks::FileLock> {
    kuvo_store::locks::file_lock_within(&guard_path(home, kept)?, Duration::from_secs(2))
}
fn pending(home: &Path, id: &str) -> io::Result<bool> {
    let (at, base, kept, landing) = job(home, id)?;
    let s = journal(&at)?;
    if s.result.complete() || !at.join("admitted").is_file() {
        return Ok(false);
    }
    // The clean checkout and its comparison point are already durable.
    // Waiting for an optional retry must not hold this family or the next return.
    if s.phase == Phase::Done && matches!(s.result, Resolution::Wait(_)) && returned(&base, id).is_file() {
        return Ok(false);
    }
    landing.verify(s.action, &kept.identity)?;
    Ok(true)
}
fn previous(home: &Path, kept: &Record, id: &str) -> io::Result<()> {
    if let Some(other) = files::read_text(&marker(home, kept))?
        && other != id
        && pending(home, &other).unwrap_or_else(|e| transient(&e))
    {
        return Err(io::Error::other("Another session is bringing changes home here."));
    }
    Ok(())
}

/// Re-enter the durable step, including the interval between a completed
/// checkout and accepting its comparison point. Never replay a completed edit.
fn land(home: &Path, id: &str, action: &str, from: &str) -> io::Result<Value> {
    if matches!(action, "arrive" | "resume") && journal(&root(home, id)?)?.result.complete() {
        return Ok(Value::Null);
    }
    let (at, base, kept, landing) = job(home, id)?;
    let _guard = write_guard(home, &kept)?;
    let state = journal(&at)?;
    let marker = marker(home, &kept);
    let current = files::read(&marker)?;
    if matches!(state.result, Resolution::Released) {
        return Err(damaged());
    }
    if !at.join("admitted").is_file() {
        return Err(damaged());
    }
    let done = matches!(state.result, Resolution::Accepted);
    if matches!(
        state.result,
        Resolution::Separate { .. } | Resolution::ToCombine | Resolution::Combining { .. }
    ) {
        return shown(home, id);
    }
    if current.as_deref() != Some(id.as_bytes()) {
        if !matches!(action, "arrive" | "resume" | "retry") || done || state.phase != Phase::Prepared {
            return Err(io::Error::other("More changes have come home since then."));
        }
        previous(home, &kept, id)?;
        files::write_atomic(&marker, id.as_bytes())?;
    }
    let comparison = match landing.verify(state.action, &kept.identity).and_then(|_| inputs(&base, &at)) {
        Ok(path) => path,
        Err(e) if !done => return interrupted(&at, e),
        Err(e) => return Err(e),
    };
    if matches!(action, "undo" | "putBack") {
        let undo_wait = action == "undo" && matches!(state.result, Resolution::Wait(_))
            && state.phase != Phase::Prepared;
        if !done && !undo_wait {
            return Err(damaged());
        }
        if done && now().saturating_sub(state.at) >= WEEK {
            return Err(io::Error::other("Undo is available for seven days after the session comes home."));
        }
        let how = if action == "undo" { Action::Undo } else { Action::PutBack };
        if let Err(e) = landing.action(how) {
            if journal(&at)?.phase == Phase::Writing {
                resolve(&at, Resolution::Wait(e.to_string()))?;
                return shown(home, id);
            }
            return Err(e);
        }
        resolve(&at, Resolution::Accepted)?;
    } else if !done && matches!(action, "retry" | "arrive" | "resume") {
        if state.phase == Phase::Prepared && let Err(e) = content(&base, &at) {
            return interrupted(&at, e);
        }
        if !same_folder(&kept.folder, &kept.identity).unwrap_or(false) || start::check(&base, &kept).is_err() {
            resolve(&at, Resolution::Wait(changed_home().to_string()))?;
            return shown(home, id);
        }
        let finish = || -> io::Result<Resolution> {
            if state.phase == Phase::Prepared {
                let before = read(&comparison)?;
                let prior = revisions(&at)?;
                let here = capture_pass(&kept.folder, &base.join("base"), &Disk::default(),
                    prior.as_ref().map(|r| (&r.here, &r.local)), &mut Revisions::new())?;
                if prior.as_ref().is_none_or(|r| r.here != here) {
                    let incoming = read(&at.join("base.json"))?;
                    landing.prepare(&before, &here, &incoming, Action::Land, from)?;
                }
            }
            let report = landing.finish()?;
            if state.action == Action::Land {
                if report.uncommitted {
                    // The selected commit is already in the cache. Protect it
                    // even if some other history can't travel.
                    if let Err(error) = commits::keep_head(&at, &kept.folder, &base.join("base"))
                        && !at.join("commits-left").try_exists()?
                    {
                        return Err(error);
                    }
                }
                keep_staged(home, id, &at)?;
                if action != "arrive" && !returned(&base, id).is_file() {
                    notice::late(&at, true)?;
                }
                remember(&at, &returned(&base, id))?;
                if !report.conflicts.is_empty() {
                    return Ok(Resolution::ToCombine);
                }
            }
            Ok(Resolution::Accepted)
        };
        let result = match finish() {
            Ok(result) => result,
            Err(e) => {
                if let Err(missing) = content(&base, &at) {
                    return interrupted(&at, missing);
                }
                Resolution::Wait(e.to_string())
            }
        };
        resolve(&at, result)?;
    }
    shown(home, id)
}
fn staged(home: &Path, id: &str) -> PathBuf {
    home.join("box/kept-files").join(id).join("staged")
}

// Files the home index couldn't take belong to the person. Move the
// directory out of the disposable Undo journal before acknowledging it.
fn keep_staged(home: &Path, id: &str, at: &Path) -> io::Result<()> {
    let source = at.join("landing/staged");
    if source.try_exists()? {
        let dest = staged(home, id);
        if dest.try_exists()? || !fs::symlink_metadata(&source)?.is_dir() {
            return Err(damaged());
        }
        files::create_private_dirs(dest.parent().ok_or_else(damaged)?)?;
        files::replace_synced(&source, &dest)?;
    }
    Ok(())
}

const HOME_TITLE: &str = if cfg!(target_os = "macos") { "Back on This Mac." } else { "Back on This PC." };

fn shown(home: &Path, id: &str) -> io::Result<Value> {
    let (at, _, kept, landing) = job(home, id)?;
    let state = outcome(&at)?;
    let report = match landing.report() {
        Ok(Some((_, report, true))) => Some(report),
        Ok(_) => None,
        Err(_) if matches!(state.state, "waits" | "separate") => None,
        Err(e) => return Err(e),
    };
    let counted = report.is_some();
    let report = report.unwrap_or_default();
    let current = files::read(&marker(home, &kept))?;
    if (state.state != "waits" || state.phase == Phase::Done) && current.as_deref() != Some(id.as_bytes()) {
        return Err(damaged());
    }
    let name = kept.folder.file_name().and_then(|n| n.to_str()).unwrap_or("the project");
    let count = report.files;
    let files = if count == 1 { "file" } else { "files" };
    let (title, words, action, label) = match state.state {
        "undone" => ("Changes taken out.".into(), format!("Taken out of {name} again."), "putBack", "Put Back"),
        "waits" => {
            ("Your changes are safe.".into(), "Kuvo couldn’t bring them together yet.".into(), "retry", "Try Again")
        }
        "combining" => {
            let conflicts = report.conflicts.len();
            if conflicts == 1 {
                ("You both changed one file.".into(), "The agent is combining it.".into(), "", "")
            } else {
                (format!("You both changed {conflicts} files."), "The agent is combining them.".into(), "", "")
            }
        }
        "separate" => ("Files saved separately.".into(), "The session is in its new folder.".into(), "", ""),
        "landing" => ("Bringing the session home…".into(), format!("Updating {name}."), "", ""),
        "landed" => {
            let mut words = if report.kept_index && report.uncommitted {
                format!("{count} {files} changed in {name}. Your branch and staged files stayed as they were.")
            } else if report.kept_index {
                format!("{count} {files} changed in {name}. Your staged files stayed as they were.")
            } else if report.uncommitted {
                format!("{count} {files} changed in {name}. Your branch stayed as it was.")
            } else if report.commits > 0 {
                format!("{} commits and {count} changed {files} in {name}.", report.commits)
            } else {
                format!("{count} {files} changed in {name}.")
            };
            if !report.combined.is_empty() {
                let n = report.combined.len();
                let noun = if n == 1 { "file" } else { "files" };
                words.push_str(&format!(" The agent combined {n} {noun} with yours."));
            }
            match report.left.as_slice() {
                [] => (),
                [file] if file.len() < 160 => words.push_str(&format!(" “{file}” stayed as it was here.")),
                [_] => words.push_str(" One file stayed as it was here."),
                files => words.push_str(&format!(" {} files stayed as they were here.", files.len())),
            }
            (HOME_TITLE.to_string(), words, "undo", "Undo")
        }
        _ => return Err(damaged()),
    };
    let mut obj = json!({"id":id,"state":state.state,"title":title,"words":words,"quiet":at.join("quiet").exists(),
        "actions":[]});
    if state.state == "separate" {
        obj["state"] = "landed".into();
    }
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
    if state.state == "waits" {
        let alternative = if state.phase == Phase::Prepared {
            json!({"id":"separateFolder","label":"Use a Separate Folder"})
        } else {
            json!({"id":"undo","label":"Undo"})
        };
        obj["actions"] = json!([{"id":"retry","label":"Try Again"}, alternative]);
    } else if !action.is_empty() {
        obj["actions"] = json!([{"id":action,"label":label}]);
    }
    if let Some(first) = report.staged.first() {
        let other = report.staged.len() - 1;
        let more = if other > 0 { format!(" and {other} more") } else { String::new() };
        obj["words"] = format!(
            "{words} Kuvo saved the staged version of {first}{more} in {}.",
            if at.join("landing/staged").is_dir() { at.join("landing/staged") } else { staged(home, id) }.display()
        )
        .into();
    }
    let remaining = if matches!(state.state, "landed" | "undone" | "separate") {
        notice::line(&at)?
    } else {
        None
    };
    if let Some(line) = &remaining {
        obj["words"] = format!("{}\n{line}", obj["words"].as_str().unwrap_or_default()).into();
    }
    if let Some(why) = state.why {
        obj["why"] = why.into();
    }
    for (key, names) in [("left", report.left), ("combined", report.combined), ("beside", report.beside)] {
        obj[key] = json!(names.into_iter().take(20).collect::<Vec<_>>());
    }
    for field in ["/stays/files", "/left", "/beside", "/combined"] {
        while serde_json::to_vec(&obj)?.len() >= 1024 {
            if obj.pointer_mut(field).and_then(Value::as_array_mut).and_then(Vec::pop).is_none() {
                break;
            }
        }
    }
    if serde_json::to_vec(&obj)?.len() >= 1024 {
        if obj["why"].is_string() {
            obj["why"] = "Check the project folder and try again.".into();
        }
        if let Some(line) = remaining {
            obj["words"] = line.into();
        } else {
            obj.as_object_mut().unwrap().remove("words");
        }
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
    pub(super) fn show_trip(&self, id: &str, session: &str) -> io::Result<()> {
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
            && matches!(state.state, "landed" | "undone")
        {
            // Keep acknowledgement separate. It must never revert a concurrent Undo.
            if files::write_new(&at.join("quiet"), &[]).is_ok() {
                self.told.send_modify(|n| *n = n.wrapping_add(1));
            }
        }
    }
    fn records(&self) -> impl Iterator<Item = (String, Record)> + '_ {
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
                item.ready.then_some((id, item))
            })
    }
    fn only_trips(&self) -> impl Iterator<Item = (String, Record)> + '_ {
        self.records().filter(|(_, r)| !r.source)
    }
    pub(super) fn trip_at(&self, folder: &Path) -> Option<(String, Origin)> {
        visit(&self.home, folder)
    }
    pub(super) fn departure(&self, t: &ProjectTrip) -> io::Result<Origin> {
        if t.folder.starts_with(self.home.join("run/trips")) {
            return self.trip_at(&t.folder).map(|(_, o)| o).ok_or_else(damaged);
        }
        Origin::here(self, t)
    }
    pub(in crate::work::placements) fn trip_view(&self, session: &str) -> Option<Value> {
        let broken = |folder: Option<&Path>| json!({"computer":"here","directory":folder,"landing":{"id":"","state":"waits","title":"Check the project folder.","words":format!("Kuvo couldn’t read the return record. The session is free to continue. Its saved copies are in {}.",self.home.join("run/trips").display()),"actions":[],"left":[],"beside":[],"combined":[]}});
        let (id, kept) = match self.current_trip(session) {
            Ok(found) => found?,
            Err(_) => return Some(broken(None)),
        };
        let origin = kept.origin?;
        let here = link(self).ok()?.reader().view().roster.here.map(|k| encode(&k))?;
        let mut project = json!({"computer":here,"directory":kept.folder});
        if kept.home {
            let at = root(&self.home, &id).ok()?;
            let Ok(state) = outcome(&at) else {
                return Some(broken(Some(&kept.folder)));
            };
            if let Resolution::Separate { folder, ready: true, .. } = journal(&at).ok()?.result {
                project["directory"] = json!(folder);
            }
            if matches!(state.state, "landed" | "undone") && now().saturating_sub(state.at) >= WEEK {
                return None;
            }
            if (state.state != "waits" || state.phase == Phase::Done)
                && let Ok((_, _, original, _)) = job(&self.home, &id)
                && files::read_text(&marker(&self.home, &original)).ok().flatten().as_ref() != Some(&id)
            {
                // Only Undo belongs to the newest landing. An earlier
                // session still needs the address of its own copy.
                let words = notice::line(&at).ok()??;
                project["landing"] = json!({"id":id,"state":"landed","title":HOME_TITLE,"words":words,
                    "quiet":at.join("quiet").exists(),"actions":[],"left":[],"beside":[],"combined":[]});
                return Some(project);
            }
            project["landing"] = match shown(&self.home, &id) {
                Ok(v) => v,
                Err(_) => return Some(broken(Some(&kept.folder))),
            };
        } else if !same_folder(&kept.folder, &kept.identity).unwrap_or(false) {
            project["shown"] = json!({"tone":"quiet","card":false,"words":format!("The project folder is no longer at {}.",kept.folder.display())});
        } else {
            project["home"] = origin.public();
            if let Some(left) = kept.stays.filter(|s| s.left_count > 0) {
                project["shown"] = json!({"tone":"quiet","card":true,"words":format!("Kuvo saved {} separately in {}.",left.left.join(", "),root(&self.home,&id).ok()?.join("settings").display())});
            }
        }
        Some(project)
    }

    pub(in crate::work::placements) async fn home_action(&self, id: &str, action: &str) -> io::Result<Value> {
        let at = root(&self.home, id)?;
        let row = record(&at)?;
        let state = journal(&at)?;
        let reply = if action == "separateFolder"
            || (matches!(action, "retry" | "resume")
                && matches!(state.result, Resolution::Separate { ready: false, .. }))
        {
            self.separate(id, &row).await?
        } else {
            let _attempt = match (&state.result, action) {
                (Resolution::ToCombine | Resolution::Combining { .. }, "retry" | "undo") => {
                    return shown(&self.home, id);
                }
                (Resolution::Wait(_), "retry" | "undo") if state.phase == Phase::Done => {
                    Some(self.retire_attempt(&at, &row).await?)
                }
                _ => None,
            };
            let _folder = if row.folder.is_dir() && (!state.result.complete() || matches!(action, "undo" | "putBack")) {
                Some(self.engine.get().ok_or_else(unavailable)?.folders().enter(&row.folder).await?)
            } else {
                None
            };
            let (home, key, how, from) = (self.home.clone(), id.to_owned(), action.to_owned(), row.from.clone());
            blocking(move || land(&home, &key, &how, &from)).await?
        };
        self.told.send_modify(|n| *n = n.wrapping_add(1));
        if matches!(action, "retry" | "resume") && reply["state"] == "combining" {
            self.combine(id);
        }
        if matches!(action, "retry" | "resume") {
            let _ = self.send_late_acceptance(id, &row);
        }
        if matches!(action, "undo" | "putBack" | "resume" | "retry") {
            self.notify_sessions(id, &row).await;
        }
        if action != "arrive" && journal(&at).is_ok_and(|s| s.result.complete()) {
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
        let home = self.home.clone();
        blocking(move || {
            if keep_copy(&home, &at, &folder).unwrap_or(true) {
                return Ok(None);
            }
            let stage = tempfile::Builder::new().prefix("trip-").tempdir_in(&at)?;
            let before = Point::at(&at, &origin)?.snapshot(&at, false)?;
            let after = capture(&folder, stage.path(), &Disk::default())?;
            let mut changed = BTreeSet::new();
            let mut compare = |old: &BTreeMap<String, File>, now: &BTreeMap<String, File>| {
                for path in old.keys().chain(now.keys()) {
                    if old.get(path) != now.get(path) {
                        changed.insert(path.clone());
                    }
                }
            };
            match (&before.git, &after.git) {
                (Some(a), Some(b)) => {
                    let prior = at.join("base");
                    let git = Git::scratch(&folder, &prior)?;
                    let current = Git::scratch(&folder, stage.path())?;
                    for (old, now) in [(&a.work, &b.work), (&a.index, &b.index)] {
                        if old != now {
                            compare(&git.tree(old)?, &current.tree(now)?);
                        }
                    }
                    // The incoming checkout carried no ignored untracked files
                    // except settings. Count new local work only for Delete.
                    changed.extend(Git::at(&folder).ignored(&[])?.into_iter().filter(|name| !private(name)));
                }
                (None, None) => compare(&before.files, &after.files),
                _ => return Err(changed_home()),
            }
            changed.extend(after.left_behind(&folder, stage.path())?.0);
            let mut names = changed.iter().take(2).map(|s| format!("“{s}”")).collect::<Vec<_>>().join(", ");
            if changed.len() > 2 {
                names.push_str(&format!(" and {} more", changed.len() - 2));
            }
            let detail = if names.is_empty() {
                String::new()
            } else {
                format!(" Changes to {names} haven’t gone back to {}.", origin.name)
            };
            Ok(Some(format!("{detail} When its last session leaves, this copy stays in the trash for seven days.")))
        })
        .await
    }

    pub(super) async fn trip_retired(
        &self,
        session: &str,
        folder: Option<&Path>,
    ) -> io::Result<()> {
        // A deleted session supplies its last directory. On a move, the
        // local sending record owns that fact even for a newly begun root.
        let mut folders: BTreeSet<_> = if let Some(dir) = folder {
            BTreeSet::from([dir.to_owned()])
        } else {
            self.records()
                .filter(|(_, r)| r.source && r.sessions.iter().any(|s| s == session))
                .map(|(_, r)| r.folder)
                .collect()
        };
        // A session in a linked worktree has a directory outside the visit.
        // Its placement still identifies the checkout that owns the Git data.
        {
            let kept = self.kept.lock().map_err(|_| damaged())?;
            folders.extend(kept.placements.iter()
                .filter(|p| self.visiting(p) && p.sessions.iter().any(|s| s == session))
                .filter_map(|p| p.directory.as_ref().map(PathBuf::from)));
        }
        let candidates: Vec<_> = self
            .only_trips()
            .filter(|(_, r)| !r.home && folders.contains(&r.folder))
            .collect();
        for (id, old) in candidates {
            if folder.is_some() {
                self.finish_visit(&id, &old, Finish::Deleted).await?;
            } else {
                self.schedule_return(id, old, Finish::Moved);
            }
        }
        Ok(())
    }

    // The switch and comparison are durable. Keep the single move driver
    // free even when Git is slow or the other computer stops replying.
    fn schedule_return(&self, id: String, old: Record, mut reason: Finish) {
        let Ok(mut active) = self.returning.lock() else { return };
        if let Some(pending) = active.get_mut(&id) {
            if *pending != Some(Finish::Moved) { *pending = Some(reason); }
            return;
        }
        active.insert(id.clone(), None);
        let places = self.clone();
        tokio::spawn(async move {
            loop {
                let _ = places.finish_visit(&id, &old, reason).await;
                // Take the pending event or unregister under the same lock.
                let Ok(mut active) = places.returning.lock() else { break };
                let Some(next) = active.get_mut(&id).and_then(Option::take) else {
                    active.remove(&id);
                    break;
                };
                reason = next;
            }
        });
    }

    async fn finish_visit(&self, id: &str, old: &Record, reason: Finish) -> io::Result<()> {
        let at = root(&self.home, id)?;
        if !at.join("admitted").is_file()
            || self
                .home
                .join("run/moves")
                .join(format!("{id}.json"))
                .exists()
            || old.folder != at.join("work")
            || !fs::symlink_metadata(&old.folder).is_ok_and(|m| m.is_dir())
        {
            return Ok(());
        }
        if reason == Finish::Reconnected && self.visit_in_use(old).await? {
            return Ok(());
        }
        if reason != Finish::Deleted && !at.join("closed").try_exists()? {
            let _ = self.return_commits(&at, old).await;
        }
        // Don't hold the transfer lock across a peer request. Wait for any
        // current writer before reading the final inventory and receipt.
        let path = at.join(".transfer");
        let guard = blocking(move || kuvo_store::locks::file_lock(&path)).await?;
        if self.visit_in_use(old).await? {
            return Ok(());
        }
        let places = self.clone();
        let id = id.to_owned();
        blocking(move || {
            let _guard = guard;
            let old = record(&at)?;
            if at.join("closed").try_exists()? || !old.folder.is_dir() { return Ok(()); }
            retire_copy(&places.home, &id, &old)?;
            let _ = places.tell_source(&id, &old);
            Ok(())
        }).await
    }

    async fn visit_in_use(&self, old: &Record) -> io::Result<bool> {
        let Some(agent) = self.engine.get().and_then(|e| e.agent_move()) else {
            return Ok(true);
        };
        let live = agent.project_sessions().await?;
        let sessions = {
            let kept = self.kept.lock().map_err(|_| damaged())?;
            kept.placements.iter()
                .find(|p| p.directory.as_deref().map(Path::new) == Some(old.folder.as_path()))
                .into_iter()
                .flat_map(|p| p.sessions.iter().cloned())
                .collect::<BTreeSet<_>>()
        };
        Ok(live.iter().any(|r| {
            if r.header.get("id").and_then(Value::as_str).is_some_and(|id| sessions.contains(id)) {
                return true;
            }
            r.header
                .get("location")
                .and_then(|v| v.get("directory"))
                .or_else(|| r.header.get("directory"))
                .and_then(Value::as_str)
                .is_some_and(|dir| Path::new(dir).starts_with(&old.folder))
        }))
    }

    // COMPAT(2027-04-01): a 0.8.0 copy with a confirmed return may still
    // own commits. Resume on connection, never from the periodic sweep.
    pub(in crate::work::placements) async fn resume_visits(&self) {
        let Ok(link) = link(self) else { return };
        let mut changes = link.reader().watch();
        let mut connected = BTreeSet::new();
        loop {
            let view = changes.view();
            let next = view.roster.members.iter()
                .filter(|m| link.reachable(&m.key) && commits::capable(link, &encode(&m.key)))
                .map(|m| encode(&m.key)).collect::<BTreeSet<_>>();
            if !next.is_subset(&connected) {
                let joined: BTreeSet<_> = next.difference(&connected).cloned().collect();
                let places = self.clone();
                tokio::spawn(async move {
                    for (id, old) in places.only_trips() {
                        if old.home {
                            if joined.contains(&old.peer) {
                                let _ = places.send_late_acceptance(&id, &old);
                            }
                            continue;
                        }
                        let Some(origin) = old.origin.as_ref() else { continue };
                        if !joined.contains(&origin.computer) { continue; }
                        let Ok(at) = root(&places.home, &id) else { continue };
                        if at.join("admitted").is_file() && !at.join("closed").exists()
                            && old.folder.is_dir() && matches!(Point::at(&at, origin), Ok(Point::Returned(_)))
                        {
                            places.schedule_return(id, old, Finish::Reconnected);
                        }
                    }
                });
            }
            connected = next;
            if changes.changed().await.is_err() { return; }
        }
    }
    pub(in crate::work::placements) fn landing_held(&self, session: &str) -> bool {
        matches!(self.current_trip(session),Ok(Some((id,row))) if row.home && pending(&self.home,&id).unwrap_or_else(|e|transient(&e)))
    }
}

fn keep_copy(home: &Path, at: &Path, folder: &Path) -> io::Result<bool> {
    let git = folder.join(".git");
    let Some(base) = read::<Snapshot>(&at.join("base.json"))?.git else {
        return git.try_exists();
    };
    if !fs::symlink_metadata(&git)?.is_dir() {
        return Ok(true);
    }
    let linked = git.join("worktrees");
    Ok(linked.try_exists()? && fs::read_dir(linked)?.next().is_some()
        || kuvo_services::git::Worktrees::needs_project(home, folder)
        || commits::outstanding(at, folder, &base)?)
}

/// Moves the visiting copy to the trash and says where it is. None: it stays where it was.
fn retire_copy(home: &Path, id: &str, old: &Record) -> io::Result<Option<PathBuf>> {
    let at = root(home, id)?;
    if old.source || old.home || old.folder != at.join("work") {
        return Err(damaged());
    }
    // The identity includes .git. If either check is inconclusive, leave
    // the folder alone without scheduling retries or holding up the move.
    if old.folder.try_exists()?
        && (!same_folder(&old.folder, &old.identity).unwrap_or(false)
            || keep_copy(home, &at, &old.folder).unwrap_or(true))
    {
        // A crash between the marker and rename followed by a new commit
        // must not run Git on every sweep, or hide this live folder.
        if !at.join("closed").try_exists()? && at.join("retired").try_exists()? {
            files::remove_file_synced(&at.join("retired"))?;
        }
        return Ok(None);
    }
    let path = at.join("retired");
    let time = if let Some(bytes) = files::read(&path)? {
        utf8(&bytes)?.parse::<u64>().map_err(|_| damaged())?
    } else {
        if !same_folder(&old.folder, &old.identity)? {
            return Err(damaged());
        }
        let time = now();
        files::write_new(&path, time.to_string().as_bytes())?;
        time
    };
    let to = home.join("trash").join(format!(
        "{}-trip-{id}",
        time.checked_mul(1000).ok_or_else(damaged)?
    ));
    let target = to.join("work");
    if !old.folder.try_exists()? {
        return Ok(Some(target));
    }
    if !same_folder(&old.folder, &old.identity)? || target.try_exists()? {
        return Err(damaged());
    }
    files::create_private_dirs(&to)?;
    files::replace_synced(&old.folder, &target)?;
    Ok(Some(target))
}
#[cfg(test)]
mod tests;
