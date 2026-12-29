//! Only the local confirmation reads settings. The folder pack never
//! contains them. The move's private carry holds the frozen bytes.
use super::*;
use std::io::Read;

const LIMIT: u64 = 1 << 20;
fn changed() -> io::Error {
    io::Error::other("The local settings files changed.")
}

// Like the plain project chooser, only list files in the root and one
// directory below. The final inventory accounts for deeper exclusions.
pub(super) fn list(folder: &Path) -> io::Result<Vec<String>> {
    if folder.join(".git").try_exists()? && kuvo_services::git::safe::asks_to_install() {
        return Ok(Vec::new());
    }
    let mut names = Vec::new();
    let mut dirs = vec![String::new()];
    while let Some(prefix) = dirs.pop() {
        for item in fs::read_dir(folder.join(&prefix))? {
            let item = item?;
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let kind = item.file_type()?;
            if prefix.is_empty()
                && kind.is_dir()
                && !private(&name)
                && !pack::skipped(&name)
                && !name.eq_ignore_ascii_case(".git")
                && !item.path().join(".git").try_exists()?
            {
                dirs.push(format!("{name}/"));
            }
            if kind.is_file() && private(&name) {
                let name = format!("{prefix}{name}");
                if overlay_name(folder, &name)? {
                    names.push(name);
                    if names.len() > 20 {
                        return Ok(Vec::new());
                    }
                }
            }
        }
    }
    names.sort();
    if serde_json::to_vec(&names)?.len() > 512 {
        names.clear();
    }
    Ok(names)
}

pub(super) fn remembered(home: &Path, folder: &Path, names: &[String]) -> io::Result<Option<bool>> {
    let Some((_, row)) = folder.to_str().and_then(|d| source::listed(home, d)) else {
        return Ok(None);
    };
    if row.get("copyEnv") == Some(&Value::Bool(false)) {
        return Ok(Some(false));
    }
    let Some(choice) = row.get("tripSettings") else {
        return Ok(None);
    };
    if names.is_empty()
        || choice["folder"] != home::identity(folder)?
        || choice["files"] != json!(names)
    {
        return Ok(None);
    }
    Ok(choice["copy"].as_bool())
}

fn contents(mut file: fs::File) -> io::Result<Vec<u8>> {
    let before = file.metadata()?;
    let mut data = Vec::new();
    (&mut file).take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(io::Error::other(
            "A local settings file is larger than 1 MB. Leave it here to continue.",
        ));
    }
    if before.len() != data.len() as u64 || before.modified()? != file.metadata()?.modified()? {
        return Err(changed());
    }
    Ok(data)
}

pub(super) fn freeze(home: &Path, t: &ProjectTrip, names: Option<&[String]>, expected: Option<&str>) -> io::Result<()> {
    let at = root(home, &t.id)?;
    let folder = &t.folder;
    let identity = home::stamp(home, folder)?;
    if expected.is_some_and(|stamp| stamp != identity) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput,
            "The project folder changed since you chose it."));
    }
    files::create_private_dirs(&at)?;
    let _lock = try_file_lock(&at.join(".transfer"))?;
    if at.join("choice.json").try_exists()? {
        // The source may have stopped after publishing the approved bytes
        // but before advancing the move. Never read a later .env on replay.
        let saved = Choice::check(&at, folder)?;
        let approved = if t.env == Some(true) { names.ok_or_else(changed)? } else { &[] };
        return if saved.files == approved { Ok(()) } else { Err(changed()) };
    }
    let mut remember = Vec::new();
    let choice = if t.home || t.env != Some(true) {
        // The app echoes the listed names. Agent approvals always
        // leave settings here, without changing the person's choice.
        if !t.home
            && let Some(names) = names
            && !names.is_empty()
            && list(folder)? == names
        {
            remember = names.to_vec();
        }
        Vec::new()
    } else {
        let listed = list(folder)?;
        if expected != Some(identity.as_str()) || listed.is_empty() || Some(listed.as_slice()) != names {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "The local settings files have changed since you chose them.",
            ));
        }
        remember = listed.clone();
        listed
    };
    // choice.json publishes the whole private bundle under the transfer lock.
    let private = at.join("settings");
    files::remove_tree_synced(&private)?;
    for name in &choice {
        let bytes = contents(overlay(folder, name, true)?.ok_or_else(changed)?)?;
        let path = private.join(name);
        files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
        files::write_secret(&path, &bytes)?;
    }
    if home::identity(folder)? != identity {
        return Err(changed());
    }
    write(&at.join("choice.json"), &Choice { identity, files: choice, remember })
}

#[derive(Serialize, Deserialize)]
pub(super) struct Choice {
    pub identity: String,
    pub files: Vec<String>,
    remember: Vec<String>,
}
impl Choice {
    pub(super) fn check(at: &Path, folder: &Path) -> io::Result<Self> {
        let choice: Self = read(&at.join("choice.json"))?;
        if choice.identity != home::identity(folder)? {
            return Err(io::Error::other(
                "The project folder was replaced. The session is still here.",
            ));
        }
        Ok(choice)
    }

    pub(super) fn left(&self, at: &Path, folder: &Path, shot: &Snapshot, cache: &Path) -> io::Result<LeftBehind> {
        let mut snapshot = Snapshot { git: shot.git.clone(), left: shot.left.clone(), ..Snapshot::default() };
        for name in &self.files {
            let approved = contents(kuvo_os::files::open_plain(&at.join("settings").join(name))?)?;
            if overlay(folder, name, true)?.and_then(|f| contents(f).ok()).as_deref() == Some(&approved) {
                snapshot.left.remove(name);
            } else {
                snapshot.left.insert(name.clone());
            }
        }
        let (left, left_count) = snapshot.left_behind(folder, cache)?;
        Ok(LeftBehind { left, left_count })
    }
}
pub(super) fn bundle(home: &Path, trip: &ProjectTrip, carry: &Path) -> io::Result<()> {
    let at = root(home, &trip.id)?;
    let row = record(&at)?;
    if !row.source || !row.ready || row.peer != trip.peer || row.folder != trip.folder {
        return Err(damaged());
    }
    let choice = Choice::check(&at, &trip.folder)?;
    let to = carry.join("trip-settings");
    for name in choice.files {
        if !valid(&name) || !private(&name) {
            return Err(damaged());
        }
        let path = to.join(&name);
        files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
        files::write_secret(&path, &contents(kuvo_os::files::open_plain(&at.join("settings").join(name))?)?)?;
    }
    Ok(())
}

// Run the same layout check before the switch and at installation.
// After the decision a late edit can only divert a file to private storage.
fn place(row: &Record, trees: Option<&Trees>, name: &str, bytes: &[u8], apply: bool) -> io::Result<()> {
    let folder = &row.folder;
    if !home::same_folder(folder, &row.identity)? {
        return Err(changed());
    }
    let path = folder.join(name);
    let parent = path.parent().ok_or_else(damaged)?;
    let metadata = |p: &Path| match fs::symlink_metadata(p) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    };
    if metadata(parent)?.is_some_and(|m| !m.is_dir()) || (folder != parent && metadata(&parent.join(".git"))?.is_some())
    {
        return Err(changed());
    }
    let old = match metadata(&path)? {
        None => None,
        Some(m) if m.is_file() => Some(contents(kuvo_os::files::open_plain(&path)?)?),
        _ => return Err(changed()),
    };
    if let Some(trees) = trees {
        let git = Git::at(folder);
        if git.tree(&trees.index)?.contains_key(name) {
            let file = git.tree(&trees.work)?.remove(name).ok_or_else(changed)?;
            let old = old.ok_or_else(changed)?;
            if file.mode == "120000" || old != bytes && old != git.run(&["cat-file", "blob", &file.digest])? {
                return Err(changed());
            }
            if apply {
                git.run(&["update-index", "--skip-worktree", "--", name])?;
                if old != bytes {
                    files::write_secret(&path, bytes)?;
                }
            }
            return Ok(());
        }
    }
    if let Some(old) = old {
        if old != bytes {
            return Err(changed());
        }
    } else if apply {
        files::create_private_dirs(parent)?;
        files::write_new(&path, bytes)?;
    }
    Ok(())
}

pub(super) fn install(row: &Record, carry: &Path, at: &Path, apply: bool) -> io::Result<Vec<String>> {
    let from = carry.join("trip-settings");
    let mut saved = Vec::new();
    if !from.try_exists()? {
        return Ok(saved);
    }
    if row.home || !fs::symlink_metadata(&from)?.is_dir() {
        return Err(damaged());
    }
    let snapshot: io::Result<Snapshot> = read(&at.join("base.json"));
    let mut pending = vec![String::new()];
    let mut count = 0;
    let mut size = 0;
    while let Some(prefix) = pending.pop() {
        for entry in fs::read_dir(from.join(&prefix))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = format!("{prefix}{}", entry.file_name().to_str().ok_or_else(damaged)?);
            if !valid(&name) {
                return Err(damaged());
            }
            if kind.is_dir() && prefix.is_empty() {
                pending.push(format!("{name}/"));
                continue;
            }
            count += 1;
            if count > 20 || !kind.is_file() || !source::env_like(&name.to_ascii_lowercase()) {
                return Err(damaged());
            }
            let bytes = contents(kuvo_os::files::open_plain(&entry.path())?)?;
            size += bytes.len() as u64;
            if let Err(e) =
                snapshot.as_ref().map_err(|_| damaged()).and_then(|s| place(row, s.git.as_ref(), &name, &bytes, apply))
            {
                if !apply {
                    return Err(e);
                }
                let path = at.join("settings").join(&name);
                files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
                files::write_secret(&path, &bytes)?;
                saved.push(name);
            }
        }
    }
    if !apply && size > kuvo_os::platform::available_space(at)?.saturating_sub(64 << 20) {
        return Err(io::Error::other("Free some space for the project’s settings."));
    }
    Ok(saved)
}

pub(super) fn settle(home: &Path, peer: &str, id: &str, admitted: bool, carry: Option<&Path>) -> io::Result<()> {
    let at = root(home, id)?;
    let path = at.with_extension("json");
    files::create_private_dirs(&at)?;
    let _lock = try_file_lock(&at.join(".transfer"))?;
    if !path.try_exists()? && !admitted {
        return abort(&at, peer, true);
    }
    let mut row = record(&at)?;
    if row.peer != peer {
        return Err(damaged());
    }
    let done = at.join("admitted");
    if done.try_exists()? {
        if !admitted {
            return Err(damaged());
        }
    } else if !admitted {
        if !row.source
            && !row.home
            && !row.sessions.is_empty()
            && !row.identity.is_empty()
            && row.folder.try_exists()?
            && row.identity != home::identity(&row.folder)?
        {
            return Err(changed());
        }
        // A first session already owns its reservation. After checkout
        // Stop pauses only admission. Retry needs this exact pair of bases.
        if !row.source && row.sessions.is_empty() && at.join("pending.json").try_exists()?
            && row.folder == at.join("work") && row.folder.try_exists()?
        {
            let (_, stamp): (pack::Built, String) = read(&at.join("pending.json"))?;
            if home::same_folder(&row.folder, &stamp)? {
                return files::remove_tree_synced(&at.join("pull"));
            }
        }
        abort(&at, peer, row.sessions.is_empty())?;
        return files::remove_file_synced(&path);
    } else {
        if !row.ready {
            return Err(damaged());
        }
        if row.source {
            let choice: Choice = read(&at.join("choice.json"))?;
            if !choice.remember.is_empty() {
                let _ = kuvo_services::git::change_projects(home, |projects| {
                    let Some(p) = projects.iter_mut().find(|p| {
                        p.get("directory").and_then(Value::as_str) == row.folder.to_str() && p.get("removed").is_none()
                    }) else {
                        return false;
                    };
                    p.insert(
                        "tripSettings".into(),
                        json!({"folder":choice.identity,"files":choice.remember,"copy":!choice.files.is_empty()}),
                    );
                    true
                });
            }
        } else if !row.home {
            let left = install(&row, carry.ok_or_else(damaged)?, &at, true)?;
            if !left.is_empty() {
                row.stays = Some(LeftBehind { left_count: left.len(), left });
                write(&path, &row)?;
            }
        }
        files::write_new(&done, &[])?;
    }
    if row.source {
        files::remove_tree_synced(&at.join("settings"))?;
    }
    files::remove_file_synced(&at.join("choice.json"))
}

// Keep just the negative receipt through a possible late pack offer.
// Never remove the real project. Only trip-owned staging can be discarded.
fn abort(at: &Path, peer: &str, reserved: bool) -> io::Result<()> {
    if at.join("admitted").try_exists()? {
        return Err(damaged());
    }
    let refused = at.join("aborted");
    if let Some(owner) = files::read(&refused)? {
        if owner != peer.as_bytes() {
            return Err(damaged());
        }
    } else {
        files::write_new(&refused, peer.as_bytes())?;
    }
    for entry in fs::read_dir(at)? {
        let entry = entry?;
        if matches!(entry.file_name().to_str(), Some(".transfer" | ".start" | "aborted"))
            || reserved && entry.file_name() == "work"
        {
            continue;
        }
        if entry.file_type()?.is_dir() {
            files::remove_tree_synced(&entry.path())?;
        } else {
            files::remove_file_synced(&entry.path())?;
        }
    }
    Ok(())
}
