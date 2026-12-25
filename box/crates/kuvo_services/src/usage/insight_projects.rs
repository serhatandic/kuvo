//! Which project each call was for. It's kept beside the records, not in them: a row says from
//! when a conversation was for a project, so a call's project is that of its conversation's last
//! row at or before it, as long after it's folded into a rollup or its conversation is deleted:
//!
//! ```sql
//! SELECT kind,folder,project,repository FROM insight_project
//! WHERE session=? AND since<=? ORDER BY since DESC LIMIT 1
//! ```
//!
//! A conversation's first row is from the beginning (0), also for what it used before this was
//! kept. A change counts from the start of its quarter hour (`rollup::BUCKET`), so a rollup is
//! always for one project, the one its records were for. No row at all: it isn't known.
//!
//! It stays on this computer: no record another computer is sent has it, and no error says a
//! folder.
use super::*;
use kuvo_engine::{ListedRow, LocalSessions, SIDE_OF, SessionCatalog};

pub(super) fn schema(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS insight_project(
           session TEXT NOT NULL, since INTEGER NOT NULL, noted INTEGER NOT NULL,
           kind TEXT NOT NULL, folder TEXT NOT NULL, project TEXT, repository TEXT,
           PRIMARY KEY(session,since)) WITHOUT ROWID;",
    )
}

/// Rows written in one transaction, which holds the index a few milliseconds.
const BATCH: usize = 250;
/// Between batches, so writers waiting on the index go first.
const BREATHE: std::time::Duration = std::time::Duration::from_millis(200);
/// Git reads a project's whole history for its first commit.
const GIT_MOST: std::time::Duration = std::time::Duration::from_secs(60);

/// What a conversation is for.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Place {
    /// `project`, `chat` (one of Kuvo's own), `bot` (a bot's own conversation), `none` (a folder no
    /// project holds) or `other` (one Kuvo runs for itself, with nothing that says what for).
    kind: &'static str,
    /// The folder it works in.
    folder: String,
    /// The project's folder, never its worktree's.
    project: Option<String>,
}

/// What a conversation is for: a subagent, a side chat or one Kuvo runs for another is for what
/// that one is.
fn place(catalog: &SessionCatalog, chats: &Path, id: &str, row: ListedRow<'_>) -> Place {
    let mut whose = row;
    let mut seen = BTreeSet::from([id]);
    let kind = loop {
        match whose.kind() {
            "project" => break "project",
            "bot" => break "bot",
            "chat" if Path::new(whose.directory()).starts_with(chats) => break "chat",
            "chat" => break "none",
            _ => {}
        }
        let starter = || whose.fact("line")?.as_array()?.last()?.as_str();
        let next = whose.text("parent").or_else(|| whose.text(SIDE_OF)).or_else(starter);
        match next.filter(|next| seen.insert(*next)).and_then(|next| catalog.row(next)) {
            Some(row) => whose = row,
            None => break "other",
        }
    };
    let project = (kind == "project")
        .then(|| whose.text("project").unwrap_or(whose.directory()).to_owned());
    Place { kind, folder: row.directory().to_owned(), project }
}

/// What's kept, as far as this process knows: only what differs is written.
#[derive(Default)]
struct Kept {
    /// Each conversation's kind, folder and project now; none until they're read.
    places: Option<BTreeMap<String, (String, String, Option<String>)>>,
    /// The session list as it was last read: its epoch and revision.
    at: Option<(String, u64)>,
    /// Each project's repository, once Git said it.
    repositories: BTreeMap<String, String>,
}

impl Kept {
    fn has(&self, id: &str, place: &Place) -> bool {
        let kept = self.places.as_ref().and_then(|places| places.get(id));
        kept.is_some_and(|(kind, folder, project)| {
            // (Its parent has gone: it's still for what it was for.)
            place.kind == "other" || kind == place.kind && *folder == place.folder && *project == place.project
        })
    }

    async fn repository(&mut self, place: &Place) -> Option<String> {
        let folder = match place.kind {
            "project" => place.project.as_ref()?,
            "none" => &place.folder,
            _ => return None,
        };
        if let Some(known) = self.repositories.get(folder) {
            return Some(known.clone());
        }
        let root = tokio::time::timeout(GIT_MOST, crate::git::root_commit(Path::new(folder)));
        let root = root.await.ok().flatten()?;
        self.repositories.insert(folder.clone(), root.clone());
        Some(root)
    }
}

impl Service {
    /// Keeps what each conversation is for, as the session list says it. The first look at a list
    /// fills in what isn't kept yet, a batch at a time: stopped, the next start goes on with the rest.
    pub fn follow_projects(&self, mut sessions: LocalSessions) -> tokio::task::JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut kept = Kept::default();
            loop {
                let catalog = sessions.catalog();
                // (Read whole first: what it kept from before can be behind.)
                if catalog.is_listed()
                    && catalog.pending().is_empty()
                    && let Err(error) = service.keep_projects(&catalog, &mut kept).await
                {
                    eprintln!("Couldn't keep what usage was for: {error}");
                }
                if !sessions.changed_beyond_moments().await {
                    return;
                }
            }
        })
    }

    async fn keep_projects(
        &self,
        catalog: &SessionCatalog,
        kept: &mut Kept,
    ) -> std::result::Result<(), String> {
        let Some(list) = catalog.revision() else { return Ok(()) };
        if kept.places.is_none() {
            kept.places = Some(self.on_index(|db| latest(db)).await?);
        }
        let since = kept
            .at
            .as_ref()
            .filter(|(epoch, seq)| epoch == list.epoch && *seq >= list.floor && *seq <= list.seq)
            .map(|(_, seq)| *seq);
        // (One not used for a year has no usage left to be for anything.)
        let oldest = (kuvo_store::now_ms() - native_index::KEEP).max(0) as u64;
        let chats = self.home.join("chats");
        let changed: Vec<_> = catalog
            .rows_since(since)
            .filter(|(_, row)| row.updated() >= oldest)
            .map(|(id, row)| (id.to_owned(), place(catalog, &chats, id, row)))
            .filter(|(id, place)| !kept.has(id, place))
            .collect();
        for (n, batch) in changed.chunks(BATCH).enumerate() {
            if n > 0 {
                timer_fires::sleep(Timer::UsageInsightsKeep, BREATHE).await;
            }
            let mut rows = Vec::with_capacity(batch.len());
            for (id, place) in batch {
                rows.push((id.clone(), place.clone(), kept.repository(place).await));
            }
            self.on_index(move |db| note(db, &rows, kuvo_store::now_ms())).await?;
            if let Some(places) = &mut kept.places {
                places.extend(batch.iter().map(|(id, place)| {
                    (id.clone(), (place.kind.to_owned(), place.folder.clone(), place.project.clone()))
                }));
            }
        }
        kept.at = Some((list.epoch.to_owned(), list.seq));
        Ok(())
    }

    /// Does `work` on the index, with the Insights gate held.
    async fn on_index<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> std::result::Result<T, String> {
        let service = self.clone();
        tokio::task::spawn_blocking(move || {
            let _gate = service.hold();
            service.open().and_then(|mut db| work(&mut db)).map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| error.to_string())?
    }
}

/// What each conversation is for now, as it's kept.
fn latest(db: &Connection) -> Result<BTreeMap<String, (String, String, Option<String>)>> {
    let mut query = db.prepare("SELECT session,kind,folder,project FROM insight_project ORDER BY session,since")?;
    let rows = query.query_map([], |r| Ok((r.get(0)?, (r.get(1)?, r.get(2)?, r.get(3)?))))?;
    // (The last of each stays.)
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Writes what conversations are for from `now` on, where it's not what's kept.
fn note(db: &mut Connection, rows: &[(String, Place, Option<String>)], now: i64) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let mut kept = tx.prepare_cached(
            "SELECT since,kind,folder,project FROM insight_project WHERE session=? ORDER BY since DESC LIMIT 2",
        )?;
        let mut forget = tx.prepare_cached("DELETE FROM insight_project WHERE session=? AND since=?")?;
        let mut write = tx.prepare_cached(
            // (By name: a later version may add a column.)
            "INSERT INTO insight_project(session,since,noted,kind,folder,project,repository) VALUES(?,?,?,?,?,?,?)",
        )?;
        for (session, place, repository) in rows {
            let earlier = kept
                .query_map([session], |r| {
                    let same = r.get::<_, String>(1)? == place.kind
                        && r.get::<_, String>(2)? == place.folder
                        && r.get::<_, Option<String>>(3)? == place.project;
                    Ok((r.get::<_, i64>(0)?, same))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut since = 0;
            if let Some(&(last, same)) = earlier.first() {
                if same {
                    continue;
                }
                // (The clock can go back: a row never comes before the last.)
                since = last.max(now - now.rem_euclid(rollup::BUCKET));
                if since == last {
                    // Changed again within its quarter hour: the last word counts for all of it.
                    forget.execute(params![session, last])?;
                    if earlier.get(1).is_some_and(|(_, same)| *same) {
                        continue;
                    }
                }
            }
            write.execute(params![session, since, now, place.kind, place.folder, place.project, repository])?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// Lets go of what conversations were for whose usage has all gone. Returns whether there was any.
pub(super) fn let_go(tx: &Connection, cutoff: i64, batch: i64) -> Result<bool> {
    let gone = tx.execute(
        "DELETE FROM insight_project WHERE (session,since) IN (
           SELECT session,since FROM insight_project p WHERE noted<?1
           AND NOT EXISTS (SELECT 1 FROM event e WHERE e.session=p.session)
           AND NOT EXISTS (SELECT 1 FROM insight_rollup r WHERE r.session=p.session) LIMIT ?2)",
        params![cutoff, batch],
    )?;
    Ok(gone > 0)
}

#[cfg(test)]
#[path = "insight_projects_tests.rs"]
mod tests;
