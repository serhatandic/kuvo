//! What a join checks before it adopts: the work already here, a kept link.
use super::*;

pub(super) struct SavedLink<'a> {
    pub(super) files: &'a Files,
    pub(super) previous: Option<Value>,
}

impl SavedLink<'_> {
    pub(super) fn write(&mut self, link: &Link) -> Result<(), Error> {
        // A TypeScript one-shot writer may still use the link lock while the
        // resident is stopped. Check the exact record under that same lock.
        let lock = self.files.path("run/.link.lock");
        let _guard = OwnedLock::acquire(&lock, Duration::ZERO).map_err(|source| Error::File {
            action: "claiming",
            path: lock,
            source,
        })?;
        if self.files.link::<Value>()? != self.previous {
            return Err(refused(
                "This computer’s identity changed. Run the installer again.",
            ));
        }
        write_link(self.files, link, KIND)?;
        self.previous = Some(json!(link));
        Ok(())
    }

    pub(super) fn keep_claim(&mut self, link: &mut Link, claim: &LocalClaim) -> Result<(), Error> {
        link.format_version = 1;
        link.extra.insert("installerClaim".into(), json!(claim));
        self.write(link)
    }
}

pub(super) fn check_join(
    files: &Files,
    link: &Link,
    code: &Code,
    id: &str,
    claim: Option<&LocalClaim>,
) -> Result<(), Error> {
    check_standalone(link)?;
    if link
        .setup
        .as_ref()
        .is_some_and(|setup| setup.position.primary == code.primary)
        || Identity::read(link).is_ok_and(|own| own.public == code.primary)
    {
        return Err(refused("This computer is already your main computer."));
    }
    if files.root().parent().is_some_and(crate::saved_over_ssh::account_held) {
        return Err(refused(
            "Another of your computers is changing Kuvo on this one. Try again once that’s done.",
        ));
    }
    let now = lease::wall();
    if let Some(claim) = claim {
        if !claim.adopted
            && claim.invite == id
            && !link.extra.contains_key("joinWork")
            && has_work(files, link).unwrap_or(true)
        {
            return Err(refused(
                "This computer gained work during its unfinished enrollment. Get a new installer code.",
            ));
        }
        if !claim.adopted && claim.until > now && claim.invite != id {
            return Err(refused(
                "This computer already has a request in progress. Check Computers on your main computer.",
            ));
        }
        if claim.invite == id && claim.cancel_pending {
            return Err(refused("This computer could not join."));
        }
        if claim.invite == id && claim.until <= now && claim.recovery.is_some() {
            return Err(refused(
                "The installer did not finish before the claim expired.",
            ));
        }
    }
    if code.expires <= now && !claim.is_some_and(|claim| claim.invite == id) {
        return Err(refused(
            EXPIRED,
        ));
    }
    Ok(())
}

// A previously empty, interrupted installer claim can be cancelled if new work appeared.
// Ordinary standalone enrollment no longer refuses these records.
pub(super) fn has_work(files: &Files, link: &Link) -> Result<bool, Error> {
    let now = lease::wall();
    if link.installer_invites.values().any(|entry| entry.live(now))
        || (!link.shared.is_empty() && !bootstrap_only(link))
        || link
            .extra
            .get("untold")
            .and_then(Value::as_array)
            .is_some_and(|rows| !rows.is_empty())
        || link
            .extra
            .get("appPairing")
            .and_then(|offer| offer["expires"].as_u64())
            .is_some_and(|end| end > now)
        || link.extra.get("pairing").is_some_and(|offer| {
            offer.get("issuer").is_some() && offer["expires"].as_u64().is_some_and(|end| end > now)
        })
    {
        return Ok(true);
    }
    if link.extra.contains_key("releasedWork") {
        return super::super::released::unchanged(files, link).map(|unchanged| !unchanged);
    }
    for directory in [
        "agents/sessions",
        "chats",
        "groups",
        "attachments",
        "wakes",
        "run/work/notes",
        "run/work-queue/files",
        "run/owned-data/outbox",
        "run/owned-data/edit-outbox",
        "data/opencode/storage/session",
    ] {
        if files.names(directory)?.iter().any(|name| {
            name != ".DS_Store"
                && !(directory == "run/owned-data/edit-outbox"
                    && crate::edits::bootstrap_edit(files, name))
                // (Kuvo makes its database of them as it starts.)
                && !(directory == "wakes" && name.starts_with("wakes.db"))
        }) {
            return Ok(true);
        }
    }
    if artifacts_kept(files)? || !files.wakes()?.is_empty() || super::super::queue_work::has_queue_or_session_work(files, now)? {
        return Ok(true);
    }
    // Starting the letter worker creates these folders and a writer lock.
    // Only queued records keep an otherwise unused setup from joining.
    for (directory, failed) in [("run/outbox", false), ("run/outbox/sending", true)] {
        if files
            .names(directory)?
            .iter()
            .any(|name| name.ends_with(".json") || (failed && name.ends_with(".failed")))
        {
            return Ok(true);
        }
    }
    for mark in [
        "bots/personalities.json",
        "box/time-zone.json",
        "agents/usage/settings.json",
        "run/session-settings.json",
        "run/named.json",
        "run/archived.json",
    ] {
        if files
            .read::<Value>(mark)?
            .is_some_and(|value| value != json!({}))
        {
            return Ok(true);
        }
    }
    for bot in files.names("bots")? {
        let path = files.path("bots").join(bot);
        if path.is_symlink() || path.join("bot.json").exists() {
            return Ok(true);
        }
    }
    let databases = files.names("data/opencode")?;
    for name in databases {
        if name.starts_with("opencode") && name.ends_with(".db") {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Kept artifacts, as against an initialized but empty store: its key, a
/// database without any and empty folders.
pub(crate) fn artifacts_kept(files: &Files) -> Result<bool, Error> {
    const EMPTY_STORE: &[&str] = &[
        ".DS_Store",
        "key",
        "log",
        "copies",
        "artifacts.db",
        "artifacts.db-wal",
        "artifacts.db-shm",
        "artifacts.db-journal",
        "index-v1.sqlite",
        "index-v1.sqlite-wal",
        "index-v1.sqlite-shm",
        "index-v1.sqlite-journal",
    ];
    if files
        .names("artifacts")?
        .iter()
        .any(|name| !EMPTY_STORE.contains(&name.as_str()))
    {
        return Ok(true);
    }
    for folder in ["artifacts/log", "artifacts/copies"] {
        if files.names(folder)?.iter().any(|name| name != ".DS_Store") {
            return Ok(true);
        }
    }
    let database = files.path("artifacts/artifacts.db");
    if !database.exists() { return Ok(false); }
    let any = || -> Result<bool, kuvo_store::sqlite::Error> {
        let database = kuvo_store::sqlite::open_saved(&database, std::time::Duration::from_secs(3))?;
        // (0: it was just being made, without its tables yet.)
        Ok(database.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? != 0
            && database.query_row("SELECT EXISTS (SELECT 1 FROM artifact)", [], |row| row.get(0))?)
    };
    any().map_err(|error| Error::File { action: "reading", path: database.clone(), source: std::io::Error::other(error) })
}

pub(super) fn bootstrap_only(link: &Link) -> bool {
    let Ok(setup) = link.setup() else {
        return false;
    };
    let Ok(roster) = link.member_list() else {
        return false;
    };
    // (A computer reports its Chief traces into the setup as it starts: with none, that report
    // and its outcome are no more setup data than the roster is.)
    let reports = SharedKind::SetupPrimaryBotReports;
    let own_reports = link
        .shared
        .get(&reports)
        .is_some_and(|entry| crate::actor::primary_bot::traceless(&entry.value));
    // Every computer also reports its own settings at startup. They live in its
    // local files and are reported again after joining. A setup-wide choice is work.
    let choices = SharedKind::SetupChoices;
    let own_choices = link.shared.get(&choices)
        .and_then(|entry| entry.value.as_object())
        .is_some_and(|fields| crate::choices::only_own(fields, &setup.position.primary));
    setup.role == Role::Primary
        && link.shared_outcomes.values().all(|outcome| {
            outcome.known().is_some_and(|o| {
                own_reports && o.kind == reports || own_choices && o.kind == choices
            })
        })
        && link.shared.len() == 1 + usize::from(own_reports) + usize::from(own_choices)
        && link
            .shared
            .get(&SharedKind::MembershipAndAccess)
            .is_some_and(|entry| entry.sequence == 1)
        && roster.boxes.len() == 1
        && roster.left.is_empty()
        && roster.devices().next().is_none()
        && [
            "moved",
            "removalRevisions",
            "removals",
            "wipePreparations",
            "mergedComputers",
            "installerRecoveries",
        ]
        .iter()
        .all(|field| roster.extra.get(*field).is_none_or(empty_collection))
        && roster
            .extra
            .get("devices")
            .and_then(|devices| devices.get("removed"))
            .is_none_or(empty_collection)
        && !roster.extra.contains_key("computerHistory")
}

pub(super) fn empty_collection(value: &Value) -> bool {
    value.as_array().is_some_and(Vec::is_empty)
        || value.as_object().is_some_and(serde_json::Map::is_empty)
}

pub(super) fn check_standalone(link: &Link) -> Result<(), Error> {
    let standalone = match link.setup.as_ref() {
        Some(setup) => {
            setup.role == Role::Primary && !setup.aside && link.member_list()?.boxes.len() == 1
        }
        None => {
            !["macs", "macPeers"].iter().any(|field| {
                link.extra
                    .get(*field)
                    .and_then(Value::as_array)
                    .is_some_and(|rows| !rows.is_empty())
            }) && link.extra.get("mac").and_then(Value::as_str).is_none()
        }
    };
    if !standalone {
        return Err(refused(&format!(
            "{} is part of another setup. Unlink it there first (its conversations, projects and bots stay on it), then add it here.",
            link.name.as_deref().unwrap_or("This computer")
        )));
    }
    Ok(())
}

#[cfg(all(test, unix, debug_assertions))]
mod tests {
    use super::*;
    use kuvo_store::{sqlite, test_cuts::Cuts};
    use std::{fs, path::Path, time::Duration};

    #[test]
    fn artifacts_that_were_only_just_being_made_are_none() {
        let home = tempfile::tempdir().unwrap();
        let kept = |home: &Path| artifacts_kept(&Files::new(home.to_owned())).unwrap();
        fs::create_dir(home.path().join("artifacts")).unwrap();
        let cuts = Cuts::of(home.path());
        let db = sqlite::open_wal(&home.path().join("artifacts/artifacts.db"), Duration::from_secs(3), "artifacts",
            &[|db| db.execute_batch("CREATE TABLE artifact (id TEXT PRIMARY KEY)")]).unwrap();
        for (at, cut) in cuts.ended().iter().enumerate() {
            assert!(!kept(cut.path()), "stop {at}");
        }
        db.execute("INSERT INTO artifact VALUES ('first')", []).unwrap();
        assert!(kept(home.path()));
    }
}
