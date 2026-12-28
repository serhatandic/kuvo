//! Only the local confirmation reads settings. The folder pack never
//! contains them. The move's private carry holds the frozen bytes.
use super::*;
use crate::work::placements::live;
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
                && !skip(&name)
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

pub(super) fn freeze(home: &Path, t: &ProjectTrip, names: Option<&[String]>) -> io::Result<()> {
    let at = root(home, &t.id)?;
    let folder = &t.folder;
    let identity = home::identity(folder)?;
    let mut remember = Vec::new();
    let choice = if t.home || t.env == Some(false) {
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
        if t.env == Some(true) {
            if listed.is_empty() || Some(listed.as_slice()) != names {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "The local settings files have changed since you chose them.",
                ));
            }
            remember = listed.clone();
            listed
        } else if remembered(home, folder, &listed)? == Some(true) {
            listed
        } else {
            Vec::new()
        }
    };
    files::create_private_dirs(&at)?;
    let _lock = try_file_lock(&at.join(".transfer"))?;
    if at.join("choice.json").try_exists()? {
        return Err(changed());
    }
    let private = tempfile::Builder::new().prefix("trip-").tempdir_in(&at)?;
    for name in &choice {
        let bytes = contents(overlay(folder, name, true)?.ok_or_else(changed)?)?;
        let path = private.path().join(name);
        files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
        files::write_secret(&path, &bytes)?;
    }
    if home::identity(folder)? != identity {
        return Err(changed());
    }
    if !choice.is_empty() {
        files::replace_synced(private.path(), &at.join("settings"))?;
    }
    write(
        &at.join("choice.json"),
        &Choice {
            identity,
            files: choice,
            remember,
        },
    )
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

    pub(super) fn left(&self, at: &Path, folder: &Path, shot: &Snapshot) -> io::Result<LeftBehind> {
        let mut snapshot = Snapshot {
            git: shot.git.clone(),
            left: shot.left.clone(),
            ..Snapshot::default()
        };
        for name in &self.files {
            let approved = contents(kuvo_os::files::open_plain(&at.join("settings").join(name))?)?;
            if overlay(folder, name, true)?
                .and_then(|f| contents(f).ok())
                .as_deref()
                == Some(&approved)
            {
                snapshot.left.remove(name);
            } else {
                snapshot.left.insert(name.clone());
            }
        }
        let (left, left_count) = snapshot.left_behind(folder, &at.join("base"))?;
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
        files::write_secret(
            &path,
            &contents(kuvo_os::files::open_plain(&at.join("settings").join(name))?)?,
        )?;
    }
    Ok(())
}

fn install(folder: &Path, carry: &Path, at: &Path) -> io::Result<()> {
    let from = carry.join("trip-settings");
    if !from.try_exists()? {
        return Ok(());
    }
    if !fs::symlink_metadata(&from)?.is_dir() {
        return Err(damaged());
    }
    let mut pending = vec![String::new()];
    let mut count = 0;
    while let Some(prefix) = pending.pop() {
        for entry in fs::read_dir(from.join(&prefix))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let name = format!(
                "{prefix}{}",
                entry.file_name().to_str().ok_or_else(damaged)?
            );
            if !valid(&name) || live::behind_link(folder, &name) {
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
            let path = folder.join(&name);
            let bytes = contents(kuvo_os::files::open_plain(&entry.path())?)?;
            let mut tracked = false;
            if let Some(trees) = read::<Snapshot>(&at.join("base.json"))?.git {
                let git = Git::at(folder);
                let expected = git.tree(&trees.work)?.remove(&name);
                tracked = git.tree(&trees.index)?.contains_key(&name);
                if let Some(blob) = expected {
                    if blob.mode == "120000" || !fs::symlink_metadata(&path)?.is_file() {
                        return Err(changed());
                    }
                    let old = contents(kuvo_os::files::open_plain(&path)?)?;
                    if old != bytes && old != git.run(&["cat-file", "blob", &blob.digest])? {
                        return Err(changed());
                    }
                } else if path.try_exists()?
                    && contents(kuvo_os::files::open_plain(&path)?)? != bytes
                {
                    return Err(changed());
                }
                if tracked {
                    git.run(&["update-index", "--skip-worktree", "--", &name])?;
                }
            }
            if tracked {
                files::write_secret(&path, &bytes)?;
            } else if path.try_exists()? {
                if contents(kuvo_os::files::open_plain(&path)?)? != bytes {
                    return Err(changed());
                }
            } else {
                files::create_private_dirs(path.parent().ok_or_else(damaged)?)?;
                files::write_new(&path, &bytes)?;
            }
        }
    }
    Ok(())
}

pub(super) fn settle(
    home: &Path,
    peer: &str,
    id: &str,
    admitted: bool,
    carry: Option<&Path>,
) -> io::Result<()> {
    let at = root(home, id)?;
    let path = at.with_extension("json");
    files::create_private_dirs(&at)?;
    let _lock = try_file_lock(&at.join(".transfer"))?;
    if !path.try_exists()? && !admitted {
        return abort(&at, peer);
    }
    let row = record(&at)?;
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
            && !row.identity.is_empty()
            && row.folder.try_exists()?
            && row.identity != home::identity(&row.folder)?
        {
            return Err(changed());
        }
        abort(&at, peer)?;
        return files::remove_file_synced(&path);
    } else {
        if !row.ready {
            return Err(damaged());
        }
        if row.source {
            if row.home {
                let (visitor, origin) = home::visit(home, &row.folder).ok_or_else(damaged)?;
                if row.origin.as_ref() != Some(&origin) {
                    return Err(damaged());
                }
                let dest = root(home, &visitor)?;
                home::remember(&at, &home::returned(&dest, &visitor))?;
            }
            let choice: Choice = read(&at.join("choice.json"))?;
            if !choice.remember.is_empty() {
                let _ = kuvo_services::git::change_projects(home, |projects| {
                    let Some(p) = projects.iter_mut().find(|p| {
                        p.get("directory").and_then(Value::as_str) == row.folder.to_str()
                            && p.get("removed").is_none()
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
            if row.identity != home::identity(&row.folder)? {
                return Err(changed());
            }
            install(&row.folder, carry.ok_or_else(damaged)?, &at)?;
        }
        files::write_new(&done, &[])?;
    }
    files::remove_tree_synced(&at.join("settings"))?;
    files::remove_file_synced(&at.join("choice.json"))
}

// Keep just the negative receipt through a possible late pack offer.
// Never remove the real project. Only trip-owned staging can be discarded.
fn abort(at: &Path, peer: &str) -> io::Result<()> {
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
        if matches!(entry.file_name().to_str(), Some(".transfer" | "aborted")) {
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
