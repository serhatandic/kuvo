//! Each sidebar and waiting-count follower keeps its merged list. A turn here or on another
//! computer edits individual rows. Changes to who owns or lists a row, computer standing and
//! other structural changes still use the full merge in `View::sidebar_made`.

use std::sync::Arc;

use super::*;
use crate::setup_lists::Copy as ListCopy;

type ArchivedGroup = GetKuvoSessionsListStatus200ArchivedGroupsItem;

/// The merged list made whole, with what it was made from beside this computer's rows.
pub(super) struct Made {
    pub(super) line: SidebarLine,
    pub(super) peers: PeerParts,
    /// Whose sub-session each row is.
    pub(super) leads: sub_sessions::Leads,
    /// This computer's archived groups.
    pub(super) local_archived: Vec<ArchivedGroup>,
}

/// What your other computers add to the merged list beside their rows, in the order it's added.
#[derive(Default)]
pub(super) struct PeerParts {
    pub(super) projects: BTreeMap<String, ProjectFacts>,
    /// Members of local projects with at least one session running elsewhere.
    pub(super) visiting: BTreeMap<String, BTreeSet<String>>,
    pub(super) archived: Vec<ArchivedGroup>,
    pub(super) needs: Vec<NeedsYou>,
    pub(super) pull_reasons: BTreeMap<String, String>,
}

impl PeerParts {
    pub(super) fn track(&mut self, id: &String, facts: &Facts, present: bool) {
        if in_projects(facts)
            && let Some(members) = facts.project.as_ref().and_then(|key| self.visiting.get_mut(key))
        {
            if present { members.insert(id.clone()); } else { members.remove(id); }
        }
    }

    pub(super) fn local_pages(&self, sessions: &BTreeMap<String, Facts>, projects: &mut BTreeMap<String, ProjectFacts>) {
        for (key, members) in &self.visiting {
            if let Some(project) = projects.get_mut(key) {
                let rows = members.iter().filter_map(|id| sessions.get_key_value(id)).collect();
                set_project_page(key, project, rows);
            }
        }
    }
}

/// The merged list as one follower keeps it.
#[derive(Default)]
pub struct MergedList {
    kept: Option<Kept>,
    /// Which sessions its lists have beside each other (`list_under`).
    listed: Beside,
    /// How many times it was made whole.
    #[cfg(test)]
    wholes: usize,
}

struct Kept {
    made: Made,
    /// The rows of `made.line` with an unread turn, and those that ask: the only ones that can be a
    /// read target or wait on you.
    unread: BTreeSet<String>,
    asked: BTreeSet<String>,
    /// Those Chats lists, and those Pinned lists.
    chats: BTreeSet<String>,
    pinned: BTreeSet<String>,
    listed: Beside,
    from: MadeFrom,
}

/// Inputs to the last merge. Announcements only count for moves and standing.
struct MadeFrom {
    read_marks: Arc<crate::setup_lists::read_marks::Marks>,
    list: Option<LocalList>,
    local: Computer,
    roster: Arc<crate::directory::Roster>,
    move_notices: Arc<crate::moves::Notices>,
    ownership: Ownership,
    /// Those that moved away and aren't listed there yet.
    left: Vec<String>,
    copies: Vec<(ComputerKey, Arc<ListCopy<Lists>>)>,
    /// The rows those copies list, by id (looked up once a copy is new, not on every change).
    listed_elsewhere: BTreeSet<String>,
    origins: Vec<(String, String, Standing, bool)>,
    hints: Vec<(String, String, Millis)>,
    excluded: BTreeSet<String>,
    pending_computers: Vec<Computer>,
}

impl MadeFrom {
    fn of(view: &View, now: Millis) -> Self {
        let copies = copies(view);
        let listed_elsewhere = copies.iter().flat_map(|(_, copy)| &copy.value.sessions).map(|row| row.id.clone()).collect();
        Self {
            read_marks: view.read_marks.clone(),
            list: view.local.list.clone(),
            local: view.roster.local(),
            roster: Arc::clone(&view.roster),
            move_notices: Arc::clone(&view.move_notices),
            ownership: view.local.ownership.clone(),
            left: view.still_left(now).map(|(id, _)| id.clone()).collect(),
            copies,
            listed_elsewhere,
            origins: origins(view, now),
            hints: hints(view, now),
            excluded: view.read_excluded(),
            pending_computers: view.pending_lists(),
        }
    }

    /// The context that decides which computer can show each row.
    fn same_besides_rows(&self, view: &View, now: Millis) -> bool {
        let list = view.local.list.as_ref();
        Arc::ptr_eq(&self.read_marks, &view.read_marks)
            && Arc::ptr_eq(&self.roster, &view.roster)
            && Arc::ptr_eq(&self.move_notices, &view.move_notices)
            && self.list.as_ref().map(|list| &list.epoch) == list.map(|list| &list.epoch)
            && self.local == view.roster.local()
            && self.ownership == view.local.ownership
            && view.still_left(now).map(|(id, _)| id).eq(&self.left)
            && self.origins == origins(view, now)
            && self.hints == hints(view, now)
            && self.excluded == view.read_excluded()
            && self.pending_computers == view.pending_lists()
    }
}

/// Your other computers' copies of their lists, in the roster's order.
fn copies(view: &View) -> Vec<(ComputerKey, Arc<ListCopy<Lists>>)> {
    view.roster
        .members
        .iter()
        .filter_map(|peer| Some((peer.key, Arc::clone(view.lists.get(&peer.key)?))))
        .collect()
}

/// How each of them stands now, as its rows say it.
fn origins(view: &View, now: Millis) -> Vec<(String, String, Standing, bool)> {
    view.list_origins(now)
        .map(|(_, origin)| (origin.computer.id, origin.computer.name, origin.standing, origin.rental))
        .collect()
}

/// The moves your other computers are still telling of (`View::move_address`).
fn hints(view: &View, now: Millis) -> Vec<(String, String, Millis)> {
    view.roster
        .members
        .iter()
        .filter_map(|peer| view.announced.get(&kuvo_wire::keys::encode(&peer.key)))
        .flat_map(|entry| &entry.moved)
        .filter(|hint| now.saturating_sub(hint.at) < crate::moves::ROUTING_FOR)
        .map(|hint| (hint.session.clone(), hint.key.clone(), hint.at))
        .collect()
}

/// This computer's projects in their order.
fn local_order(projects: &BTreeMap<String, ProjectFacts>) -> Vec<String> {
    let here = projects.iter().filter(|(_, facts)| facts.on.is_none()).map(|(id, facts)| (id.clone(), facts.clone())).collect();
    ordered_projects(&here)
}

/// What a follower is told next.
pub enum Next {
    /// Nothing to list yet.
    Unlisted,
    /// The list is as it was.
    Same,
    /// The list, made whole (the first time).
    Whole,
    /// The sessions changed since (`gone`: those that left); the rest of the list whole.
    Changed { sessions: BTreeMap<String, Facts>, gone: Vec<String> },
}

impl MergedList {
    /// The list for a follower whose lists are as `listed` says.
    pub fn new(listed: Beside) -> Self {
        Self { listed, ..Self::default() }
    }

    /// The list as it is now.
    pub fn line(&self) -> Option<&SidebarLine> {
        self.kept.as_ref().map(|kept| &kept.made.line)
    }

    /// The list now, from `view`: what changed since it was last read.
    pub fn next(&mut self, view: &View, now: Millis) -> Next {
        if let Some(kept) = &mut self.kept
            && let Some(next) = kept.rows_alone(view, now)
        {
            return next;
        }
        #[cfg(test)]
        {
            self.wholes += 1;
        }
        let Some(mut made) = view.sidebar_made(now) else {
            self.kept = None;
            return Next::Unlisted;
        };
        if self.listed != Beside::All {
            list_under(&made.leads, &made.line.sessions, &mut made.line.projects, &mut made.line.chats, &mut made.line.unread_sessions, self.listed);
        }
        if self.listed == Beside::BotsApart && view.local.list.is_some() {
            let order = local_order(&made.line.projects);
            made.line.start_project = Some(order.first().cloned().map_or(Nullable::Null(Null), Nullable::Value));
            made.line.project_order = Some(order);
        }
        let kept = Kept::new(made, self.listed, MadeFrom::of(view, now));
        let next = match self.kept.take() {
            None => Next::Whole,
            Some(before) => match sidebar_changes(&before.made.line, &kept.made.line) {
                None => Next::Same,
                Some(line) => Next::Changed { sessions: line.sessions, gone: line.gone.unwrap_or_default() },
            },
        };
        self.kept = Some(kept);
        next
    }

    /// The line for a follower that asked for only what changed: those sessions, every other field
    /// whole.
    pub fn changed_line(&self, sessions: BTreeMap<String, Facts>, gone: Vec<String>) -> Option<SidebarLine> {
        let line = self.line()?;
        Some(SidebarLine {
            full: None,
            sessions,
            gone: (!gone.is_empty()).then_some(gone),
            pending_computers: line.pending_computers.clone(),
            at: line.at.clone(),
            projects: line.projects.clone(),
            project_order: line.project_order.clone(),
            start_project: line.start_project.clone(),
            archived_groups: line.archived_groups.clone(),
            needs_you: line.needs_you.clone(),
            pending: line.pending.clone(),
            pull_reasons: line.pull_reasons.clone(),
            unread_sessions: line.unread_sessions.clone(),
            chats: line.chats.clone(),
            pinned: line.pinned.clone(),
        })
    }

    /// What waits on you (`View::waiting_counts`), from the list as it is now.
    pub fn waiting_counts(&self, view: &View, now: Millis) -> Option<routes::get_kuvo_setup_waiting_counts::Status200> {
        let kept = self.kept.as_ref()?;
        let asked = kept.asked.iter().map(String::as_str).collect();
        view.waiting_counts_of(&kept.made.line, &asked, now)
    }
}

impl Kept {
    fn new(made: Made, listed: Beside, from: MadeFrom) -> Self {
        let rows = |keep: fn(&Facts) -> bool| -> BTreeSet<String> {
            made.line.sessions.iter().filter(|(_, facts)| keep(facts)).map(|(id, _)| id.clone()).collect()
        };
        let (unread, asked) = (rows(|facts| facts.unread.is_some()), rows(|facts| facts.asked.is_some()));
        let (chats, pinned) = (rows(in_chats), rows(in_pinned));
        Self { made, unread, asked, chats, pinned, listed, from }
    }

    /// Check the entire edit before touching the kept list. Shared rows are
    /// unchanged even when a heartbeat has advanced the copy's receipt time.
    fn peer_edits<'a>(&self, view: &'a View, now: Millis, projects: &mut BTreeSet<String>) -> Option<Vec<(&'a String, Facts)>> {
        let mut edits = Vec::new();
        for ((lists, origin), (key, before)) in view.list_origins(now).zip(&self.from.copies) {
            if Arc::ptr_eq(view.lists.get(key)?, before) {
                continue;
            }
            let old = &before.value;
            if old.sessions.len() != lists.sessions.len() || old.waiting != lists.waiting
                || old.pull_reason != lists.pull_reason || old.projects.len() != lists.projects.len()
                || old.projects.iter().zip(&lists.projects).any(|(a, b)| {
                    a.directory != b.directory || a.facts.id != b.facts.id || a.facts.name != b.facts.name
                })
            {
                return None;
            }
            for (was, row) in old.sessions.iter().zip(&lists.sessions) {
                if Arc::ptr_eq(was, row) { continue; }
                // A move, a conflicting owner or a change of grouping needs the full merge.
                let shown = self.made.line.sessions.get(&row.id)?;
                if was.id != row.id || shown.on.is_none() || shown.computer.as_ref() != Some(&origin.computer)
                    || shown.archived == Some(true) || row.facts.archived == Some(true)
                    || shown.kind != row.facts.kind || shown.home != row.facts.home
                    || in_projects(shown) != in_projects(&row.facts)
                {
                    return None;
                }
                let facts = view.peer_session(row, &origin, &self.from.local);
                if facts.project != shown.project { return None; }
                if let Some(home) = shared_project_home(&facts) {
                    projects.insert(home.to_owned());
                }
                edits.push((&row.id, facts));
            }
        }
        Some(edits)
    }

    fn rows_alone(&mut self, view: &View, now: Millis) -> Option<Next> {
        let list = view.local.list.as_ref()?;
        let before = self.from.list.as_ref()?;
        if !self.from.same_besides_rows(view, now) || list.needs_you.is_none() {
            return None;
        }
        let (changed, gone) = list.sessions.changed_since(&before.sessions, Arc::ptr_eq);
        let elsewhere = &self.from.listed_elsewhere;
        if changed.iter().map(|(id, _)| *id).chain(gone.iter().copied()).any(|id| elsewhere.contains(id)) {
            return None;
        }
        let mut projects_changed = BTreeSet::new();
        let peer_edits = self.peer_edits(view, now, &mut projects_changed)?;
        // A visitor hosted here contributes to its home computer's page, too.
        for (id, row) in &changed {
            let was = self.made.line.sessions.get(*id);
            if was.and_then(|facts| facts.home.as_ref()) != row.facts.home.as_ref() {
                return None;
            }
            if let Some(home) = &row.facts.home {
                if was.is_none_or(|facts| in_projects(facts) != in_projects(&row.facts))
                    || before.sessions.get(*id).is_none_or(|old| old.facts.project != row.facts.project)
                {
                    return None;
                }
                projects_changed.insert(home.computer.clone());
            }
        }
        if gone.iter().any(|id| self.made.line.sessions.get(*id).is_some_and(|facts| facts.home.is_some())) {
            return None;
        }
        self.from.copies = copies(view);
        if changed.is_empty() && gone.is_empty() && peer_edits.is_empty()
            && list.seq == before.seq && list.projects == before.projects && list.needs_you == before.needs_you
            && list.pending == before.pending && list.pull_reason == before.pull_reason
        {
            return Some(Next::Same);
        }
        let line = &mut self.made.line;
        let mut sessions = BTreeMap::new();
        let mut left = Vec::new();
        let mut archived_touched = false;
        // The ordinary sidebar and waiting counts both keep these cuts. They
        // contain IDs, counts and the latest time, never the titles. A grouped
        // sidebar also filters Chats by who started each conversation.
        let mut recut = self.listed != Beside::All || !gone.is_empty();
        // (Sessions whose sub-sessions may have changed with these rows.)
        let mut touched = BTreeSet::new();
        let local_edits = changed.into_iter().map(|(id, row)| (id, local_session(row, &self.from.local)));
        for (id, mut facts) in local_edits.chain(peer_edits) {
            let was = line.sessions.get(id);
            facts.sub_sessions = was.and_then(|was| was.sub_sessions.clone());
            archived_touched |= facts.archived == Some(true) || was.is_some_and(|was| was.archived == Some(true));
            if was == Some(&facts) {
                continue;
            }
            if let Some(was) = was { self.made.peers.track(id, was, false); }
            self.made.peers.track(id, &facts, true);
            recut |= was.is_none_or(|was| {
                in_chats(was) != in_chats(&facts) || in_pinned(was) != in_pinned(&facts)
                    || was.pinned != facts.pinned || was.updated != facts.updated
            });
            for (set, on) in [
                (&mut self.unread, facts.unread.is_some()),
                (&mut self.asked, facts.asked.is_some()),
                (&mut self.chats, in_chats(&facts)),
                (&mut self.pinned, in_pinned(&facts)),
            ] {
                if on { set.insert(id.clone()) } else { set.remove(id) };
            }
            self.made.leads.change(id, was, Some(&facts), &mut touched);
            line.sessions.insert(id.clone(), facts.clone());
            sessions.insert(id.clone(), facts);
        }
        for id in gone {
            if let Some(was) = line.sessions.remove(id) {
                self.made.peers.track(id, &was, false);
                archived_touched |= was.archived == Some(true);
                self.unread.remove(id);
                self.asked.remove(id);
                self.chats.remove(id);
                self.pinned.remove(id);
                self.made.leads.change(id, Some(&was), None, &mut touched);
                left.push(id.clone());
            }
        }
        for id in touched {
            let told = self.made.leads.subs(&id, &line.sessions);
            if let Some(facts) = line.sessions.get_mut(&id)
                && facts.sub_sessions != told
            {
                facts.sub_sessions = told;
                sessions.insert(id, facts.clone());
            }
        }
        // The peer's own counts include rows that may have moved. Count
        // only the rows this merge actually lists for that computer.
        for (lists, origin) in view.list_origins(now) {
            if projects_changed.contains(&origin.computer.id) {
                let rows = line.sessions.iter().filter(|(_, facts)| shared_project_home(facts) == Some(&origin.computer.id));
                self.made.peers.projects.extend(peer_projects(rows, lists, &origin));
            }
        }
        let local = &self.from.local;
        let mut projects: BTreeMap<_, _> = list
            .projects
            .iter()
            .map(|(id, facts)| {
                let mut facts = facts.clone();
                facts.computer = Some(local.clone());
                (id.clone(), named_project(id, facts))
            })
            .collect();
        self.made.peers.local_pages(&line.sessions, &mut projects);
        let names = |projects: &BTreeMap<String, ProjectFacts>| {
            projects.iter().map(|(id, facts)| (id.clone(), facts.name.clone())).collect::<Vec<_>>()
        };
        let local_projects = |line: &SidebarLine| {
            line.projects.iter().filter(|(_, facts)| facts.on.is_none()).map(|(id, facts)| (id.clone(), facts.name.clone())).collect::<Vec<_>>()
        };
        // (Archived groups name every archived row: made again only when one of those or a
        // project's name changed, and otherwise kept as they were.)
        let archived_groups = if archived_touched || names(&projects) != local_projects(line) {
            let here: BTreeMap<String, Facts> = line
                .sessions
                .iter()
                .filter(|(_, facts)| facts.on.is_none())
                .map(|(id, facts)| (id.clone(), facts.clone()))
                .collect();
            self.made.local_archived = archived(&here, &projects);
            let mut groups = self.made.local_archived.clone();
            groups.extend(self.made.peers.archived.iter().cloned());
            (groups != line.archived_groups).then_some(groups)
        } else {
            None
        };
        projects.extend(self.made.peers.projects.iter().map(|(id, facts)| (id.clone(), facts.clone())));
        let mut needs: BTreeMap<_, _> = list
            .needs_you
            .iter()
            .flatten()
            .map(|row| (row.session.clone(), row.clone()))
            .collect();
        for need in &self.made.peers.needs {
            needs.insert(need.session.clone(), need.clone());
        }
        let mut needs_you: Vec<_> = needs.into_values().filter(|need| !line.sessions.get(&need.session).is_some_and(of_group_chat)).collect();
        let at = |id: &str| {
            line.sessions.get(id).and_then(|facts| facts.asked.as_ref()).and_then(Number::as_f64).unwrap_or_default()
        };
        needs_you.sort_by(|a, b| at(&b.session).total_cmp(&at(&a.session)).then(a.session.cmp(&b.session)));
        let excluded = &self.from.excluded;
        let unread = kuvo_protocol::session_unread::targets(
            self.unread.iter().filter_map(|id| Some((id.as_str(), unread_row(line.sessions.get(id)?)))),
            |id| line.sessions.get(id).map(unread_row),
            |id| line.sessions.get(id).is_some_and(|facts| facts.on.is_some() || !excluded.contains(id)),
        );
        let cut = |ids: &BTreeSet<String>| {
            cut_list(ids.iter().filter_map(|id| line.sessions.get_key_value(id)), FIRST_SHOWN)
        };
        let (mut chats, pinned) = if recut {
            (Some(cut(&self.chats)), Some(cut(&self.pinned)))
        } else {
            (line.chats.clone(), line.pinned.clone())
        };
        let mut unread = Some(unread.into_iter().map(|target| GetKuvoSessionsListStatus200UnreadSessionsItem {
            session: target.session, root: target.root, project: target.project, unread: target.unread.into(), by_bot: None,
        }).collect());
        if self.listed != Beside::All {
            list_under(&self.made.leads, &line.sessions, &mut projects, &mut chats, &mut unread, self.listed);
        }
        let project_order = local_order(&projects);
        let mut pull_reasons = BTreeMap::new();
        if let Some(reason) = &list.pull_reason {
            pull_reasons.insert(local.id.clone(), reason.clone());
        }
        pull_reasons.extend(self.made.peers.pull_reasons.iter().map(|(id, reason)| (id.clone(), reason.clone())));
        let whole = SidebarLine {
            unread_sessions: unread,
            chats,
            pinned,
            at: format!("{}.{}", list.epoch, list.seq),
            full: Some(true),
            gone: None,
            sessions: BTreeMap::new(),
            projects,
            start_project: Some(project_order.first().cloned().map_or(Nullable::Null(Null), Nullable::Value)),
            project_order: Some(project_order),
            archived_groups: Vec::new(),
            needs_you,
            pending: list.pending.clone().filter(|pending| !pending.is_empty()),
            pending_computers: Some(self.from.pending_computers.clone()),
            pull_reasons: (!pull_reasons.is_empty()).then_some(pull_reasons),
        };
        let same = sessions.is_empty()
            && left.is_empty()
            && whole.unread_sessions == line.unread_sessions
            && whole.chats == line.chats
            && whole.pinned == line.pinned
            && whole.at == line.at
            && whole.projects == line.projects
            && whole.project_order == line.project_order
            && whole.start_project == line.start_project
            && archived_groups.is_none()
            && whole.needs_you == line.needs_you
            && whole.pending == line.pending
            && whole.pending_computers == line.pending_computers
            && whole.pull_reasons == line.pull_reasons;
        let rows = std::mem::take(&mut line.sessions);
        let archived_groups = archived_groups.unwrap_or_else(|| std::mem::take(&mut line.archived_groups));
        *line = SidebarLine { sessions: rows, archived_groups, ..whole };
        self.from.list = Some(list.clone());
        Some(if same { Next::Same } else { Next::Changed { sessions, gone: left } })
    }
}

#[cfg(test)]
#[path = "merged_tests.rs"]
mod tests;
