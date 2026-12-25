//! A session's sub-sessions in the merged list (`subSessions`): its subagents, its side chats, and
//! the sessions and reviews it started, on any of your computers, one level down. The computer an
//! app is on makes them from the rows it has; they're never told to another computer, which makes
//! its own from the same rows, a row from an earlier Kuvo's too.

use std::collections::{BTreeMap, BTreeSet};

use super::{Facts, Kind, at_work, newest, of_group_chat};

pub const FEATURE: &str = "sessions.sub-sessions";

/// How far up a session's starters are followed.
const MOST_STEPS: usize = 101;

/// Whose sub-session a row is, by its own facts alone.
fn lead(facts: &Facts) -> Option<&str> {
    let started = || facts.line.as_ref()?.last().map(String::as_str);
    match facts.kind {
        Kind::Subagent => facts.parent.as_deref(),
        Kind::Project | Kind::Chat => started(),
        // (Of the hidden ones only these are for you to open: a run of Kuvo's own isn't.)
        Kind::Hidden if facts.side_of.is_some() => facts.side_of.as_deref(),
        Kind::Hidden if facts.review_part.is_some() => started(),
        _ => None,
    }
}

/// The session `id` was started by, where the same list has both: the same project's, or Chats.
/// None for one you pinned, which keeps its own row there.
fn beside<'a>(id: &str, sessions: &'a BTreeMap<String, Facts>) -> Option<&'a str> {
    let facts = sessions.get(id)?;
    let (over, its) = sessions.get_key_value(lead(facts)?)?;
    let together = match (&facts.kind, &its.kind) {
        (Kind::Chat, Kind::Chat) => true,
        (Kind::Project, Kind::Project) => facts.project.is_some() && facts.project == its.project,
        _ => false,
    };
    let listed = |facts: &Facts| facts.archived != Some(true) && facts.away != Some(true) && !of_group_chat(facts);
    (together && facts.pinned != Some(true) && listed(facts) && listed(its)).then_some(over.as_str())
}

/// The rows of a project's list or Chats that show only under the session that started them.
#[derive(Default)]
pub(super) struct Under<'a> {
    pub(super) rows: BTreeSet<&'a str>,
    /// The sessions over one of those that's at work or waiting on you.
    pub(super) busy: BTreeSet<&'a str>,
}

/// Which rows have each session as their lead.
#[derive(Default)]
pub(super) struct Leads {
    of: BTreeMap<String, BTreeSet<String>>,
    /// Those of them that are sessions of a project or chats themselves.
    started: BTreeSet<String>,
}

impl Leads {
    /// The leads of `sessions`, each row told its sub-sessions.
    pub(super) fn tell(sessions: &mut BTreeMap<String, Facts>) -> Self {
        let mut leads = Self::default();
        for (id, facts) in &*sessions {
            leads.add(id, facts);
        }
        for id in leads.of.keys() {
            let told = leads.subs(id, sessions);
            if let Some(facts) = sessions.get_mut(id) {
                facts.sub_sessions = told;
            }
        }
        leads
    }

    fn add(&mut self, id: &str, facts: &Facts) {
        if let Some(lead) = lead(facts).filter(|lead| *lead != id) {
            self.of.entry(lead.to_owned()).or_default().insert(id.to_owned());
            if matches!(facts.kind, Kind::Project | Kind::Chat) {
                self.started.insert(id.to_owned());
            }
        }
    }

    /// Row `id` was `was` and is `now` (none: not there). `touched` gains every session whose
    /// sub-sessions that may change.
    pub(super) fn change(&mut self, id: &str, was: Option<&Facts>, now: Option<&Facts>, touched: &mut BTreeSet<String>) {
        if let Some(before) = was.and_then(lead) {
            if let Some(rows) = self.of.get_mut(before) {
                rows.remove(id);
                if rows.is_empty() {
                    self.of.remove(before);
                }
            }
            self.started.remove(id);
            touched.insert(before.to_owned());
        }
        if let Some(facts) = now {
            self.add(id, facts);
            touched.extend(lead(facts).map(str::to_owned));
            touched.insert(id.to_owned());
        }
    }

    /// Session `id`'s sub-sessions as they show: those waiting on you, those at work, then the
    /// newest. None when it has none. (Archived ones are in Archived, and a bot's are its own
    /// page's.)
    pub(super) fn subs(&self, id: &str, sessions: &BTreeMap<String, Facts>) -> Option<Vec<String>> {
        if !matches!(sessions.get(id)?.kind, Kind::Project | Kind::Chat) {
            return None;
        }
        let mut rows: Vec<(&String, &Facts)> = self
            .of
            .get(id)?
            .iter()
            .filter_map(|id| sessions.get_key_value(id))
            .filter(|(_, facts)| facts.archived != Some(true) && facts.away != Some(true))
            .collect();
        let rank = |facts: &Facts| if facts.asked.is_some() { 0 } else if at_work(facts) { 1 } else { 2 };
        rows.sort_by(|(id, a), (other, b)| {
            rank(a).cmp(&rank(b)).then_with(|| newest(&a.created, &b.created)).then_with(|| id.cmp(other))
        });
        (!rows.is_empty()).then(|| rows.into_iter().map(|(id, _)| id.clone()).collect())
    }

    /// The rows that show only under the session that started them. That one has a row of its own:
    /// what a sub-session started keeps its own too, as nothing is listed two steps in.
    pub(super) fn under<'a>(&'a self, sessions: &'a BTreeMap<String, Facts>) -> Under<'a> {
        let mut under = Under::default();
        for id in &self.started {
            let Some(over) = beside(id, sessions) else { continue };
            // (Up to the first with a row for certain, every second one is under the next. One that
            // goes round in circles keeps its row.)
            let steps = std::iter::successors(Some(over), |id| beside(id, sessions)).take(MOST_STEPS).count();
            if steps % 2 == 0 || steps == MOST_STEPS {
                continue;
            }
            under.rows.insert(id);
            if sessions.get(id).is_some_and(|facts| facts.asked.is_some() || at_work(facts)) {
                under.busy.insert(over);
            }
        }
        under
    }
}
