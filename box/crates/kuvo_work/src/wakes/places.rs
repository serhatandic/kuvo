//! Whose wake-ups and watches a home keeps (`wakes/wakes.db`), and which of them may go now.

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

use kuvo_store::{sqlite, wakes::{Database, Place, Tables, from_files}};

use super::{folder::{folder_name, names, text}, listing::{Detail, Listing}};

pub(crate) type Kept<T> = Result<T, sqlite::Error>;

#[derive(Clone)]
pub struct Places {
    pub(crate) home: PathBuf,
    pub(crate) bots: PathBuf,
    pub(crate) run: PathBuf,
    pub(crate) database: Arc<Database>,
}

impl Places {
    pub fn of(home: &Path) -> Self {
        Self { home: home.to_owned(), bots: home.join("bots"), run: home.join("run"), database: Database::of(home) }
    }

    /// What's kept; an error also where nothing is known of it yet.
    pub(crate) fn read<T>(&self, read: impl FnOnce(&Tables<'_>) -> Kept<T>) -> Kept<T> {
        self.database.read(|tables| from_files::known(tables).and_then(|()| read(tables)))
    }

    /// The same of the bot or conversation `id`: an error also where its own aren't known yet.
    pub(crate) fn read_of<T>(&self, id: &str, read: impl FnOnce(&Tables<'_>) -> Kept<T>) -> Kept<T> {
        self.database.read(|tables| from_files::known_of(tables, id).and_then(|()| read(tables)))
    }

    /// Where a place's clock is set, and a bot's other things are. (A conversation has no folder:
    /// its clock is the one above it.)
    pub(crate) fn folder(&self, place: &Place) -> PathBuf {
        if place.session.is_some() { self.home.join("wakes").join(&place.id) } else { self.bots.join(&place.id) }
    }

    /// The conversation a place's go to; none for a bot without one.
    pub(crate) fn session_of(&self, place: &Place) -> Option<String> {
        match &place.session {
            Some(session) => Some(session.clone()),
            None => Some(text(&self.bots.join(&place.id).join("session")).trim().to_owned()).filter(|session| !session.is_empty()),
        }
    }

    /// Some conversations still have their own wake-ups from before
    /// they belonged to a bot. Both places wait for the same edit check.
    pub(super) fn bot_sessions(&self) -> BTreeMap<String, String> {
        names(&self.bots).into_iter()
            .filter(|id| crate::bots::here::bot_id(id))
            .filter_map(|id| {
                let session = text(&self.bots.join(&id).join("session"));
                let session = session.trim();
                (!session.is_empty()).then(|| (session.to_owned(), id))
            })
            .collect()
    }

    /// The conversations that live on another computer for now.
    pub(crate) fn away(&self) -> BTreeSet<String> {
        kuvo_peers::moves::away_sessions(&self.run)
    }

    /// Whether a place is still there to be sent to or changed: neither it nor its conversation is
    /// being deleted, as far as that can be read.
    pub(crate) fn stays(&self, place: &Place, session: &str) -> bool {
        self.stays_beside(&crate::bots::deleting_sessions(&self.run), place, session)
    }

    fn stays_beside(&self, deleting: &BTreeSet<String>, place: &Place, session: &str) -> bool {
        !deleting.contains(session)
            && (place.session.is_some() || matches!(crate::bots::deleting(&self.bots.join(&place.id)), Ok(false)))
    }

    /// Where a conversation's are kept: its bot's place, or its own; none for one that lives on
    /// another computer now, is being deleted, or has none yet.
    pub(crate) fn place_of(&self, session: &str) -> Kept<Option<Place>> {
        if !folder_name(session) || self.away().contains(session) {
            return Ok(None);
        }
        // (While one can't be read, nobody knows whether it's that bot's.)
        let mut bots = kuvo_store::files::list_checked(&self.bots).map(drop);
        let bot = names(&self.bots).into_iter().find(|id| match std::fs::read(self.bots.join(id).join("session")) {
            Ok(its) => String::from_utf8_lossy(&its).trim() == session,
            Err(error) => {
                if !matches!(error.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) {
                    bots = Err(error);
                }
                false
            }
        });
        let id = bot.as_deref().unwrap_or(session);
        let kept = self.read_of(id, |tables| tables.place(id))?;
        if bot.is_none() && kept.is_none() {
            bots.map_err(kuvo_store::sqlite::Error::from)?;
            self.read(from_files::bots_known)?;
        }
        Ok(kept.or_else(|| bot.map(|id| Place { id, ..Place::default() })).filter(|place| self.stays(place, session)))
    }

    /// Every place with the conversation its go to, the bots' first, but for those being deleted.
    pub(crate) fn all(&self) -> Kept<Vec<(Place, String)>> {
        let places = self.read(|tables| tables.places())?;
        let deleting = crate::bots::deleting_sessions(&self.run);
        Ok(places.into_iter()
            .filter_map(|place| self.session_of(&place).map(|session| (place, session)))
            .filter(|(place, session)| self.stays_beside(&deleting, place, session))
            .collect())
    }

    /// Those of them that aren't held.
    pub(crate) fn active(&self) -> Kept<Vec<(Place, String)>> {
        Ok(self.all()?.into_iter().filter(|(place, _)| place.hold.is_none()).collect())
    }

    /// Only runnable work can keep a rental awake. Apply a bot's edit
    /// check to its own place and to jobs still filed under its session.
    pub(super) fn runnable(&self, checked: Option<&std::collections::HashSet<String>>, now: i64) -> Kept<Option<i64>> {
        let active = self.active()?;
        let owners = self.bot_sessions();
        self.database.read(|tables| {
            let mut next = None;
            for (place, session) in active {
                let bot = owners.get(&session).or_else(|| place.session.is_none().then_some(&place.id));
                let checking = bot.is_some_and(|id| checked.is_none_or(|held| held.contains(id)));
                // This round only checks work already due. A heartbeat
                // during the check must still tell the broker when to return.
                let retry = place.retry.map_or(0, |retry| retry.0);
                let wake = if checking && retry <= now {
                    tables.next_due_after(&place.id, now)?
                } else {
                    tables.next_due(&place.id)?.map(|at| at.max(retry))
                };
                let watch = (!checking && tables.count(&place.id)?.1 > 0).then_some(now + 60);
                next = next.into_iter().chain(wake).chain(watch).min();
            }
            Ok(next)
        })
    }

    #[cfg(test)]
    /// When the next wake-up goes (s): the earliest of every place not held, past a retry's wait.
    pub(crate) fn next_due(&self) -> Kept<Option<i64>> {
        let mut soonest = None;
        for (place, _) in self.active()? {
            if let Some(due) = self.database.read(|tables| tables.next_due(&place.id))? {
                soonest = soonest.into_iter().chain([due.max(place.retry.map_or(0, |retry| retry.0))]).min();
            }
        }
        Ok(soonest)
    }

    /// How many wake-ups and watches wait in the places that aren't held.
    pub fn waiting(&self) -> Kept<(usize, usize)> {
        let active = self.active()?;
        self.database.read(|tables| active.iter().try_fold((0, 0), |(wakes, watches), (place, _)| {
            let (more, checks) = tables.count(&place.id)?;
            Ok((wakes + more, watches + checks))
        }))
    }

    /// All of `id`'s goes to `folder`, in the trash, if it has any.
    pub(crate) fn retire(&self, id: &str, folder: &Path) -> Kept<()> {
        let Some(all) = self.database.read(|tables| tables.all(id))? else { return Ok(()) };
        all.save(folder)?;
        self.database.write(|tables| tables.remove_place(id))
    }

    /// A bot's or a conversation's own, by its ID.
    pub(crate) fn listing(&self, id: &str, detail: Detail) -> Kept<Listing> {
        Ok(self.read_of(id, |tables| tables.all(id))?.map(|all| Listing::of(&all, detail)).unwrap_or_default())
    }
}

/// The wake-ups and watches that wait on this computer (held ones left out), followed as they change.
pub struct Scheduled {
    places: Places,
    changes: tokio::sync::watch::Receiver<u64>,
}

impl Scheduled {
    pub fn new(home: &Path) -> Self {
        let places = Places::of(home);
        Self { changes: places.database.changes(), places }
    }

    /// How many there are now; none where some can't be read. What's asked last is what
    /// [`Self::changed`] follows.
    pub fn count(&mut self) -> Option<usize> {
        self.changes.borrow_and_update();
        self.places.read(from_files::all_known).and_then(|()| self.places.waiting()).ok().map(|(wakes, watches)| wakes + watches)
    }

    pub async fn changed(&mut self) {
        // (Its sender is `places`'s own.)
        let _ = self.changes.changed().await;
    }
}
