//! What this computer shows of the others' lists, merged.
use super::*;

/// This computer answers checks for queued bot deletions before scheduled work.
pub const BOT_DELETE_CHECK: &str = "bots.held.check";
/// This computer requests history when a probe's fallback price flags differ.
pub const USAGE_FALLBACK_REVISION: &str = "line.usage-fallback-revision";
/// Answers for its usage when asked, and asks for others' when somebody looks at it: between two that
/// say so, none is sent unasked.
pub const USAGE_ON_DEMAND: &str = "line.usage-on-demand";

/// What a computer says it reads of the setup's values: the analytics switch, and your
/// instructions for every session.
pub const SETUP_ANALYTICS: &str = "analytics";
pub const SETUP_INSTRUCTIONS: &str = "instructions";
/// As the main computer it adds what a computer that joins had of its own to the setup's instructions.
pub const SETUP_INSTRUCTIONS_IMPORT: &str = "instructions.import";
pub const SETUP_QUEUE_USE: &str = "queueUse";
pub(super) const SESSIONS_STARTING: &str = "sessions.starting";
pub const SETUP_SUBAGENTS: &str = "subagents";
pub const SETUP_USAGE_NOTICES: &str = "usage.shared-notices";
pub const SETUP_PRIMARY_BOT: &str = "primaryBot";
pub const SETUP_CHOICES: &str = "setup.choices";
/// It takes how sessions start from the setup, and its own of that from another computer.
pub const SETUP_START: &str = "setup.start-mode";
/// As the main computer it takes each change another computer sends once, in the order made.
pub const SETUP_CHANGES_ONCE: &str = "setup.changes-once";
const SETUP_VALUES: [&str; 10] = [SETUP_CHANGES_ONCE, SETUP_CHOICES, SETUP_START, SETUP_USAGE_NOTICES, SETUP_ANALYTICS, SETUP_INSTRUCTIONS, SETUP_INSTRUCTIONS_IMPORT, SETUP_QUEUE_USE, SETUP_SUBAGENTS, SETUP_PRIMARY_BOT];
/// What this computer's `kuvo/info` serves but doesn't tell the others: no computer or app has
/// ever read it of another. Releases up to 0.8.0-beta.60 read only 300 names of a computer's list
/// and take a longer one as cut (#5590): without these, a box's list fits. (`vault.system-key`,
/// since e48ba2af2, is read nowhere, and since #5573 a vault's key may be in a private file.)
pub(super) const NOT_TOLD: [&str; 3] = ["vault.system-key", "work-queue.start-empty", "vault.rebuild"];
/// What the releases that read only 300 names (up to 0.8.0-beta.60) know and look for in another
/// computer's list, told before everything newer. The list has long outgrown 300: told by name
/// alone, their part ended before `typed.delivery`, and a message held there waited for good.
/// Fixed, as no release reads that few any more: a new feature isn't added here.
/// COMPAT(2027-03-11): Goes once no supported computer can still run one of those releases.
const TOLD_FIRST: &str = include_str!("told_first.txt");

fn told_first(name: &str) -> bool {
    static NAMES: std::sync::LazyLock<std::collections::HashSet<&str>> = std::sync::LazyLock::new(|| TOLD_FIRST.lines().collect());
    NAMES.contains(name)
}

/// What a conversation on another computer does (`View::peer_turn`).
pub struct PeerTurn {
    pub at_work: bool,
    pub asked: Option<i64>,
}

/// How long a conversation that moved stays listed here for its new computer to list it (ms): that
/// one may be deleted there at once, or that computer gone.
const LEFT_AT_MOST: Millis = 30_000;

#[derive(Clone)]
pub struct View {
    pub(crate) read_marks: Arc<read_marks::Marks>,
    pub roster: Arc<Roster>,
    pub local: Arc<Local>,
    pub(crate) queue_waiting: Option<Arc<lists::QueueWaiting>>,
    pub(crate) local_lists: Option<Arc<Lists>>,
    /// The rows of conversations that moved away and left this computer's list, each with when,
    /// until the computer it went to is heard listing it.
    pub(crate) left: Arc<BTreeMap<String, (Arc<lists::LocalSession>, Millis)>>,
    pub(crate) reach: Arc<Reach>,
    pub(crate) announced: Arc<Announcements>,
    pub(crate) lists: BTreeMap<ComputerKey, Arc<Copy<Lists>>>,
    /// The models each of the others last told of.
    pub(crate) models: BTreeMap<ComputerKey, Arc<lists::ToldModels>>,
    /// What a computer said of its accounts before it started again and hasn't read them yet.
    pub(crate) earlier_accounts: BTreeMap<ComputerKey, Arc<lists::accounts::Accounts>>,
    pub(crate) notice_copies: BTreeMap<ComputerKey, Arc<Copy<History>>>,
    pub(super) local_archives: Option<Arc<Archives>>,
    /// The rented computers' plans, where this box holds the account (`RentalPlans`).
    pub(super) plan_hint: Option<String>,
    pub plan_hints: BTreeMap<ComputerKey, String>,
    pub(crate) rental_plans: Option<Arc<super::RentalPlans>>,
    pub(super) archive_copies: BTreeMap<ComputerKey, Arc<Copy<Archives>>>,
    pub(crate) notices: Arc<History>,
    pub(crate) bell_marks: Arc<notices::Marks>,
    pub(crate) live_requests: Option<Arc<notices::LiveRequests>>,
    pub(crate) awaiting_live_requests: bool,
    pub(crate) move_notices: Arc<crate::moves::Notices>,
    pub(crate) move_waiting: Arc<BTreeSet<String>>,
    pub(crate) activities: BTreeMap<ComputerKey, Arc<activity::Saved>>,
    pub relay_connected: bool,
    pub(super) bridge: Option<Arc<BridgeAdmission>>,
    pub(super) update: Arc<UpdatePublication>,
    pub(super) work_calls: bool,
    pub(super) transfers: bool,
    pub(super) agent_moves: bool,
    pub(super) submission_recovery: bool,
    pub(super) conversation_search: bool,
    pub search_copies: BTreeMap<String, Millis>,
    /// What this computer's `kuvo/info` serves (none for a peer resident started on its own).
    pub(super) served: Arc<[&'static str]>,
    pub(crate) endpoint: Option<Arc<relay::Endpoint>>,
    pub(crate) system: Option<Arc<str>>,
    pub(crate) versions: LocalVersions,
    /// COMPAT(2027-03-11): The released beta.1 Macs that enrolled this machine (none in a setup).
    /// Goes once no supported upgrade, repair or rollback can reach this older installation.
    pub(crate) legacy_macs: Arc<Vec<ComputerKey>>,
    /// Computers a client asked to reach again (Connect), by key, and when.
    pub(crate) reaching: Arc<BTreeMap<ComputerKey, Millis>>,
}

impl View {
    /// Whether nothing in it was replaced since `before` was published: each part is shared until
    /// it changes, so the same parts mean the same view. (Every field is named: one added later
    /// can't be left out.)
    pub(super) fn unchanged_since(&self, before: &Self) -> bool {
        fn same<T: ?Sized>(now: &Arc<T>, then: &Arc<T>) -> bool { Arc::ptr_eq(now, then) }
        fn same_maybe<T: ?Sized>(now: &Option<Arc<T>>, then: &Option<Arc<T>>) -> bool {
            match (now, then) {
                (Some(now), Some(then)) => Arc::ptr_eq(now, then),
                (None, None) => true,
                _ => false,
            }
        }
        fn same_each<K: Eq, T>(now: &BTreeMap<K, Arc<T>>, then: &BTreeMap<K, Arc<T>>) -> bool {
            now.len() == then.len()
                && now.iter().zip(then).all(|((key, now), (other, then))| key == other && Arc::ptr_eq(now, then))
        }
        let Self {
            read_marks, roster, local, queue_waiting, local_lists, left, reach, announced, lists, models, earlier_accounts, notice_copies, local_archives, rental_plans, plan_hint, plan_hints,
            archive_copies, notices, bell_marks, live_requests, awaiting_live_requests, move_notices, move_waiting, activities, relay_connected, bridge,
            update, work_calls, transfers, agent_moves, submission_recovery, conversation_search, search_copies,
            served, endpoint, system, versions, legacy_macs, reaching,
        } = self;
        same(read_marks, &before.read_marks)
            && same(roster, &before.roster) && same(local, &before.local)
            && same_maybe(queue_waiting, &before.queue_waiting)
            && same_maybe(local_lists, &before.local_lists) && same(left, &before.left) && same(reach, &before.reach)
            && same(announced, &before.announced) && same_each(lists, &before.lists)
            && same_each(models, &before.models)
            && same_each(earlier_accounts, &before.earlier_accounts)
            && same_each(notice_copies, &before.notice_copies)
            && same_maybe(local_archives, &before.local_archives)
            && plan_hint == &before.plan_hint && plan_hints == &before.plan_hints
            && same_maybe(rental_plans, &before.rental_plans)
            && same_each(archive_copies, &before.archive_copies) && same(notices, &before.notices)
            && same(bell_marks, &before.bell_marks)
            && same_maybe(live_requests, &before.live_requests)
            && *awaiting_live_requests == before.awaiting_live_requests
            && same(move_notices, &before.move_notices) && same(move_waiting, &before.move_waiting)
            && same_each(activities, &before.activities) && *relay_connected == before.relay_connected
            && same_maybe(bridge, &before.bridge) && same(update, &before.update)
            && *work_calls == before.work_calls && *transfers == before.transfers
            && *agent_moves == before.agent_moves && *submission_recovery == before.submission_recovery
            && *conversation_search == before.conversation_search && *search_copies == before.search_copies
            && same(served, &before.served)
            && same_maybe(endpoint, &before.endpoint) && same_maybe(system, &before.system)
            && *versions == before.versions && same(legacy_macs, &before.legacy_macs)
            && same(reaching, &before.reaching)
    }

    /// The Kuvo version this computer runs, as Computers lists it.
    pub fn running_version(&self) -> Option<&str> {
        self.local_running_version()
    }

    /// The version each other computer in the setup said it runs (none where it hasn't said).
    pub fn member_versions(&self) -> Vec<(ComputerKey, Option<&str>)> {
        self.roster
            .members
            .iter()
            .map(|peer| {
                let said = self.announced.get(&encode(&peer.key)).and_then(|said| said.computer.as_ref());
                // What it runs, as this computer's own `running_version` is read (not its app's
                // version, which a Mac from before the app had one doesn't say at all).
                let version = said.and_then(|facts| facts.kuvo.as_deref().or(facts.version.as_deref()));
                (peer.key, version)
            })
            .collect()
    }

    /// Whether this computer leads the setup.
    pub fn leads(&self) -> bool {
        self.roster.main.is_some() && self.roster.main == self.roster.here
    }

    /// Each computer in the setup, this one first: its kind, and its system as it said it (none
    /// where it hasn't).
    pub fn systems(&self) -> Vec<(crate::session::ComputerKind, Option<&str>)> {
        use crate::session::ComputerKind;
        let here = if self.versions.is_mac { ComputerKind::Mac } else { ComputerKind::Machine };
        let peers = self.roster.members.iter().map(|peer| {
            let said = self.announced.get(&encode(&peer.key)).and_then(|said| said.computer.as_ref());
            (peer.kind, said.and_then(|facts| facts.system.as_deref()))
        });
        std::iter::once((here, self.system.as_deref())).chain(peers).collect()
    }

    pub(crate) fn local_running_version(&self) -> Option<&str> {
        self.update
            .facts
            .kuvo
            .as_deref()
            .or(self.versions.running.as_deref())
    }

    pub(crate) fn in_bridge_handoff(&self, peer: &str) -> bool {
        self.bridge.as_ref().is_some_and(|bridge| {
            self.announced
                .get(peer)
                .and_then(|entry| entry.computer.as_ref())
                .is_some_and(|computer| computer.in_bridge_handoff(&bridge.release))
        })
    }

    pub(crate) fn local_work_admitted(&self) -> bool {
        self.bridge.as_ref().is_none_or(|bridge| {
            !bridge.local_trial
                || self
                    .update
                    .facts
                    .kuvo
                    .as_deref()
                    .is_some_and(|version| version != bridge.release.version)
        })
    }

    /// Use the same validation for a directory update and a work actor waiting for it.
    pub(crate) fn incoming_announcement(&self, peer: &crate::directory::Member, mut value: Value, now: Millis) -> Option<Announcement> {
        let before = self.announced.get(&encode(&peer.key));
        // A metadata-only startup announcement must not replace the last good directory.
        // Older releases ignore this form, which also keeps theirs.
        let starting = value.get("list").is_none() && value["features"]
            .as_array().is_some_and(|names| names.iter().any(|name| name == SESSIONS_STARTING));
        if starting {
            value["list"] = before.map_or_else(|| json!([]), |entry| json!(entry.list));
            if let Some(entry) = before {
                value["owns"] = json!(entry.owns);
                value["groups"] = json!(entry.groups);
                value["moved"] = json!(entry.moved);
            }
        }
        Announcement::received(value, peer, now).filter(|entry| entry.at > before.map_or(0, |entry| entry.at))
    }

    /// Only release announcements can fence or release a work call. If one is already
    /// awaiting publication, follow subsequent announcements until the directory catches up.
    pub(crate) fn incoming_work_announcement(&self, peer: &crate::directory::Member, value: &Value, now: Millis, pending: bool) -> Option<(Millis, bool)> {
        let bridge = self.bridge.as_ref()?;
        let held = value.get("computer").and_then(|computer| serde_json::from_value::<crate::directory::ComputerFacts>(computer.clone()).ok())
            .is_some_and(|computer| computer.in_bridge_handoff(&bridge.release));
        if !pending && held == self.in_bridge_handoff(&encode(&peer.key)) {
            return None;
        }
        self.incoming_announcement(peer, value.clone(), now).map(|list| (list.at, held))
    }

    /// The same for what changed in one. It can't be read before it's published, so where it matters (the
    /// computer is trying out an update by what's published, or a call already waits) a call waits for it.
    pub(crate) fn changed_work_announcement(&self, peer: &crate::directory::Member, change: &Value, pending: bool) -> Option<(Millis, bool)> {
        if !pending && !self.in_bridge_handoff(&encode(&peer.key)) {
            return None;
        }
        let at = change["at"].as_i64()?;
        (at > self.announced.get(&encode(&peer.key)).map_or(0, |entry| entry.at)).then_some((at, false))
    }

    pub(crate) fn work_admitted(&self, peer: &str) -> bool {
        self.local_work_admitted() && !self.in_bridge_handoff(peer)
    }

    pub fn local_update_row(&self) -> Option<&FleetRow> {
        self.update.local_row.as_ref()
    }

    /// What this computer says of its own updates.
    pub fn local_updates(&self) -> &UpdateFacts {
        &self.update.facts
    }

    pub(crate) fn peer_update_row(&self, key: &ComputerKey) -> Option<&FleetRow> {
        self.update.peer_rows.get(key)
    }

    pub(crate) fn fleet_summary(&self) -> Option<&GetKuvoComputersStatus200FleetUpdate> {
        self.update.summary.as_ref()
    }

    /// Check for Updates uses the already persisted observation even while the
    /// receiver is still publishing its new in-memory view.
    pub fn kept_peer_is_away(&self, run: &Path, key: &ComputerKey, now: Millis) -> bool {
        let key = encode(key);
        let heard = self.announced.get(&key).and_then(|entry| entry.heard);
        Reach::load(run).peer_is_away(&key, heard, now)
    }

    pub fn peer_updates(&self, key: &ComputerKey, now: Millis) -> (bool, UpdateFacts) {
        let (presence, facts) = self.peer_update(key, now);
        (presence.away_for.is_some(), facts.unwrap_or_default())
    }

    pub fn peer_update(
        &self,
        key: &ComputerKey,
        now: Millis,
    ) -> (UpdatePresence, Option<UpdateFacts>) {
        let key = encode(key);
        let announcement = self.announced.get(&key);
        let presence =
            self.reach
                .update_presence(&key, announcement.and_then(|entry| entry.heard), now);
        let facts = announcement
            .and_then(|entry| entry.computer.as_ref())
            .map(|computer| computer.updates());
        (presence, facts)
    }

    pub fn archives(&self, now: Millis) -> Vec<RemoteArchives> {
        self.roster
            .members
            .iter()
            .filter_map(|peer| {
                let copy = self.archive_copies.get(&peer.key)?;
                Some(RemoteArchives {
                    computer: Computer {
                        id: encode(&peer.key),
                        name: peer.name.clone(),
                    },
                    standing: self.copy_standing(peer.key, copy.seen, now),
                    copy: Arc::new(copy.value.clone()),
                })
            })
            .collect()
    }

    pub fn pending_archives(&self) -> Vec<Computer> {
        self.pending(ARCHIVE_FEATURE, |key| self.archive_copies.contains_key(key))
    }

    pub fn archive_moved(&self, key: &str, session: &str) -> bool {
        self.local
            .ownership
            .journal
            .get(&(RecordScope::Session, session.into()))
            .is_some_and(|owner| {
                encode(
                    self.local
                        .ownership
                        .replacements
                        .get(&owner.key)
                        .unwrap_or(&owner.key),
                ) != key
            })
    }

    pub fn pending(&self, feature: &str, kept: impl Fn(&ComputerKey) -> bool) -> Vec<Computer> {
        self.roster
            .pending(&self.reach, &self.announced, feature, kept)
    }

    /// The agents a computer last told this one of.
    pub fn told_agents(&self, key: &ComputerKey) -> Vec<AnnouncedAgent> {
        self.announced
            .get(&encode(key))
            .map(|copy| copy.list.clone())
            .unwrap_or_default()
    }

    /// Whether the list of computers shows it as away.
    pub fn listed_away(&self, key: &ComputerKey, now: crate::reach::Millis) -> bool {
        crate::routes::peer_reach(self, key, now).0 == kuvo_protocol::routes::types::GetKuvoComputersStatus200ComputersItemReach::Away
    }

    /// Whether the relay says a computer isn't there now.
    pub fn away(&self, key: &ComputerKey) -> bool {
        self.reach.away_since(&encode(key)).is_some()
    }

    /// The relay says so, or the last word from this computer is too old.
    /// A computer never heard from is still unknown.
    pub fn peer_is_away(&self, key: &str, now: Millis) -> bool {
        self.reach.peer_is_away(key, self.announcement(key).and_then(|entry| entry.heard), now)
    }

    /// Since when the relay has said a computer isn't there, if it does now.
    pub fn away_since(&self, key: &ComputerKey) -> Option<Millis> {
        self.reach.away_since(&encode(key))
    }

    /// Whether nobody has this record any more, though `last` had it: this computer and every other
    /// one said what they have, and `last`, where it's still one of yours, answers now. While
    /// anything of that isn't known, it's false.
    pub fn held_nowhere(&self, scope: RecordScope, id: &str, last: &str, now: Millis) -> bool {
        let here = self.roster.here.is_some_and(|key| encode(&key) == last);
        let answers = |key: &str| self.relay_connected
            && self.reach.away_since(key).is_none()
            && self.confirmed_announcement(key).is_some();
        !self.local.from_last_run
            && self.local.list.is_some()
            && self.local.bots.is_some()
            && self.owner_of(scope, id, now).is_none()
            && !self.local.ownership.held.contains(&(scope, id.to_owned()))
            && self.roster.members.iter().all(|peer| {
                let key = encode(&peer.key);
                self.announced.get(&key).is_some_and(|said| !said.announces(scope, id))
                    && (key != last || answers(&key))
            })
            && (here || self.relay_connected || self.roster.members.is_empty())
    }

    /// A peer has announced itself on the wire, including older peers without features.
    pub fn has_announcement(&self, key: &ComputerKey) -> bool {
        self.announced.contains_key(&encode(key))
    }

    pub fn supports_activity_revisions(&self, key: &ComputerKey) -> bool {
        self.confirmed_announcement(&encode(key))
            .is_some_and(|entry| entry.supports(ACTIVITY_REVISIONS))
    }

    /// A missing feature only identifies a legacy peer once both move
    /// workers have started and the peer has spoken during this run.
    pub fn project_trips(&self, key: &ComputerKey) -> Option<bool> {
        let peer = self.confirmed_announcement(&encode(key))?;
        peer.features.as_ref()?;
        if !self.transfers || !self.agent_moves
            || peer.supports(crate::moves::STARTING)
            || peer.supports(crate::moves::AGENTS_STARTING)
        {
            return None;
        }
        Some(peer.supports(crate::moves::PROJECTS))
    }

    pub fn advertises(&self, key: &ComputerKey, feature: &str) -> bool {
        self.announced
            .get(&encode(key))
            .and_then(|announcement| announcement.features.as_ref())
            .is_some_and(|features| features.iter().any(|name| name == feature))
    }

    /// Whether this computer or another of the setup runs a release it may still go back from.
    pub fn any_on_trial(&self) -> bool {
        self.update.facts.switching.is_some()
            || self.roster.members.iter().any(|member| {
                self.announced.get(&encode(&member.key)).and_then(|entry| entry.computer.as_ref())
                    .is_some_and(|computer| matches!(computer.release_state(), Some(crate::reach::ReleaseState::Updating)))
            })
    }

    /// Whether a computer is a rented one that wakes by itself when its work is opened or sent, so
    /// it's on standby while it's stopped, never away: it said it's rented, and where this box
    /// holds the account, its plan is live. One that never said so, or whose plan is paused or
    /// ended, is away like any other.
    pub fn wakes_by_itself(&self, key: &ComputerKey) -> bool {
        self.advertises(key, crate::manage::RENTAL_GUEST_FEATURE)
            && self.rental_plans.as_ref().is_none_or(|plans| plans.get(key).is_some_and(|plan| plan.live()))
    }

    /// Ordinary background traffic waits for presence. Account sleep information may
    /// lag a new connection, so a live announcement always wins.
    pub fn on_standby(&self, key: &ComputerKey, now: crate::reach::Millis) -> bool {
        self.wakes_by_itself(key)
            && (self.away(key) || self.listed_away(key, now)
                || self.rental_asleep(key) && self.announcement(&encode(key)).and_then(|a| a.heard).is_none())
    }

    pub fn rental_asleep(&self, key: &ComputerKey) -> bool {
        self.rental_plans.as_ref().and_then(|plans| plans.get(key)).is_some_and(|plan| plan.live() && plan.sleeping)
    }

    pub fn rental_ended(&self, key: &ComputerKey) -> bool {
        self.rental_plans.as_ref().and_then(|plans| plans.get(key)).is_some_and(|plan| plan.state == RentalState::Ended)
    }

    /// A positive personal-computer announcement is required. Never assume a computer we
    /// haven't heard from is personal, or elect another holder just because one went away.
    pub fn search_holder(&self) -> Option<ComputerKey> {
        let here = self.roster.here?;
        let main = self.roster.main?;
        let offers = |key: &ComputerKey, feature: &str| {
            if *key == here { self.served.contains(&feature) } else { self.advertises(key, feature) }
        };
        let rental = |key: &ComputerKey| offers(key, crate::manage::RENTAL_GUEST_FEATURE);
        let personal = |key: &ComputerKey| !rental(key) && offers(key, "account.plans");
        if !rental(&main) { return personal(&main).then_some(main); }
        std::iter::once(here).chain(self.roster.members.iter().map(|peer| peer.key)).filter(personal).min()
    }

    /// Whether a computer said it's still starting the reads of its conversations (searching them,
    /// removing its projects from here): it will offer them shortly, it isn't older.
    pub fn conversations_starting(&self, key: &ComputerKey) -> bool {
        self.advertises(key, crate::memory_read::STARTING)
    }

    /// Whether a computer was heard saying what it answers, and `feature` wasn't in it.
    pub fn lacks(&self, key: &ComputerKey, feature: &str) -> bool {
        self.announced
            .get(&encode(key))
            .filter(|announcement| !announcement.features_cut)
            .and_then(|announcement| announcement.features.as_ref())
            .is_some_and(|features| !features.iter().any(|name| name == feature))
    }

    /// A computer has told us that its conversation directory is still being read.
    pub fn sessions_starting(&self, now: Millis) -> bool {
        self.relay_connected && self.roster.members.iter().any(|peer| {
            let key = encode(&peer.key);
            self.announced.get(&key).is_some_and(|entry| {
                entry.supports(SESSIONS_STARTING)
                    && !self.reach.peer_is_away(&key, entry.heard, now)
            })
        })
    }

    /// Why a conversation with no confirmed owner cannot be located yet.
    pub fn unconfirmed_session_location(&self, now: Millis) -> &'static str {
        if self.sessions_starting(now) {
            "Another computer is still starting and reading its conversations. Try again shortly."
        } else {
            "No computer has confirmed where this conversation is. Check its address with list_agents."
        }
    }

    pub fn announcing(&self, scope: RecordScope, id: &str) -> Vec<ComputerKey> {
        self.roster
            .members
            .iter()
            .filter(|member| {
                self.announced
                    .get(&encode(&member.key))
                    .is_some_and(|copy| copy.announces(scope, id))
            })
            .map(|member| member.key)
            .collect()
    }

    pub fn peer_session_name(&self, key: &ComputerKey, session: &str) -> Option<&str> {
        self.announced
            .get(&encode(key))
            .and_then(|copy| copy.list.iter().find(|agent| agent.session == session))
            .map(|agent| agent.name.as_str())
            .or_else(|| {
                self.lists
                    .get(key)?
                    .value
                    .sessions
                    .iter()
                    .find(|row| row.id == session)?
                    .facts
                    .title
                    .as_deref()
            })
    }

    /// A live bot here, or a starter another computer owns (bot or session).
    pub fn bot_starter(&self, starter: &str) -> bool {
        if let Some(row) = self.local.list.as_ref().and_then(|list| list.sessions.get(starter))
            && row.facts.away != Some(true)
        {
            return row.facts.archived != Some(true) && self.local.bots.iter().flatten()
                .any(|(_, bot)| bot.session == starter && bot.unfinished != Some(true));
        }
        self.roster.members.iter()
            .filter_map(|member| self.announced.get(&encode(&member.key)))
            .flat_map(|copy| &copy.list)
            .filter_map(AnnouncedAgent::work_bot)
            .any(|(_, session, _)| session == starter)
            || !self.announcing(RecordScope::Session, starter).is_empty()
    }

    pub fn peer_bot_named(&self, name: &str) -> Option<&AnnouncedAgent> {
        let lowered = name.to_lowercase();
        let mut candidates = self
            .roster
            .members
            .iter()
            .filter_map(|member| self.announced.get(&encode(&member.key)))
            .flat_map(|copy| &copy.list)
            .filter(|agent| agent.kind == AgentKind::Bot && agent.name.to_lowercase() == lowered);
        let found = candidates.next()?;
        candidates
            .all(|agent| agent.session == found.session)
            .then_some(found)
    }

    /// A linked bot that lives on another one of your computers, named in its own announcement.
    /// The id (not a possibly shared name) identifies it. An ambiguous handover is left unnamed.
    pub fn peer_work_bot(&self, facts: &lists::Facts) -> Option<String> {
        let id = facts.bot.as_deref()?;
        let mut candidates = self
            .roster
            .members
            .iter()
            .filter_map(|member| self.announced.get(&encode(&member.key)))
            .flat_map(|copy| &copy.list)
            .filter_map(AnnouncedAgent::work_bot)
            .filter(|(bot, _, _)| *bot == id);
        let (_, session, name) = candidates.next()?;
        if !candidates
            .all(|(_, other_session, other_name)| other_session == session && other_name == name)
        {
            return None;
        }
        crate::directory::work_title(name)
    }

    pub fn announced_sessions(&self) -> Vec<String> {
        self.roster
            .members
            .iter()
            .filter_map(|member| self.announced.get(&encode(&member.key)))
            .flat_map(|copy| copy.list.iter().map(|agent| agent.session.clone()))
            .filter(|session| session.starts_with("ses_"))
            .collect()
    }

    pub fn standing(&self, key: ComputerKey, now: Millis) -> Standing {
        self.copy_standing(key, self.lists.get(&key).map(|copy| copy.seen), now)
    }

    /// When a computer switching to a new release should be back, as its last switch took.
    pub fn back_at(&self, key: ComputerKey) -> Option<Millis> {
        let seen = self.lists.get(&key).map(|copy| copy.seen);
        self.reach.back_at(&encode(&key), seen)
    }

    pub(crate) fn copy_standing(
        &self,
        key: ComputerKey,
        seen: impl Into<Option<Millis>>,
        now: Millis,
    ) -> Standing {
        let key = encode(&key);
        let release = self.announced.get(&key).and_then(Announcement::release);
        self.reach.copy_standing(&key, seen.into(), release, now)
    }

    /// Compare routing evidence, not timestamps or an agent's activity.
    /// This avoids re-reading a queue merely because an unchanged peer heartbeat arrived.
    pub fn same_ownership_routes(&self, other: &Self) -> bool {
        if !Arc::ptr_eq(&self.local, &other.local) && self.local.ownership != other.local.ownership {
            return false;
        }
        if Arc::ptr_eq(&self.announced, &other.announced) { return true; }
        self.roster.members.iter().all(|peer| {
            let key = encode(&peer.key);
            match (self.announced.get(&key), other.announced.get(&key)) {
                (None, None) => true,
                (Some(before), Some(after)) => {
                    before.owns == after.owns && before.groups == after.groups
                        && (before.owns.is_some() || before.list.iter()
                            .map(|agent| (&agent.session, &agent.kind, &agent.id))
                            .eq(after.list.iter().map(|agent| (&agent.session, &agent.kind, &agent.id))))
                }
                _ => false,
            }
        })
    }

    pub fn next_standing_change(&self, now: Millis) -> Option<Millis> {
        self.roster.members.iter().filter_map(|peer| {
            let key = encode(&peer.key);
            let announcement = self.announced.get(&key);
            self.reach.next_standing_change(
                &key, self.lists.get(&peer.key).map(|copy| copy.seen),
                announcement.and_then(|said| said.heard), announcement.and_then(Announcement::release), now,
            )
        }).min()
    }

    // A notice copy can be old while other authenticated mail from its owner is fresh.
    // Use both observations for reach; the notice's own timestamp still orders its contents.
    pub(crate) fn notice_heard(&self, key: &str, seen: Millis) -> Millis {
        self.announced.get(key).and_then(|entry| entry.heard).unwrap_or(seen).max(seen)
    }

    /// The next instant what's shown of the other computers can change with nothing heard: a
    /// standing, a conversation's activity, or a Connect that's over. The view is told again only
    /// when it changes, so a follower that shows any of these wakes for this too.
    pub fn next_shown_change(&self, now: Millis) -> Option<Millis> {
        let connecting = self.reaching.values()
            .map(|at| at.saturating_add(crate::manage::TRY_FOR))
            .filter(|at| *at > now);
        // Archived uses its own copy; notices also consider mail since that copy.
        let copies = self.roster.members.iter().flat_map(|peer| {
            let key = encode(&peer.key);
            let release = self.announced.get(&key).and_then(Announcement::release);
            let notice = self.notice_copies.get(&peer.key).and_then(|copy| {
                self.reach.activity_away_at(&key, self.notice_heard(&key, copy.seen), release, now)
            });
            let archive = self.archive_copies.get(&peer.key).and_then(|copy| {
                self.reach.next_standing_change(&key, Some(copy.seen), None, release, now)
            });
            notice.into_iter().chain(archive)
        });
        self.next_standing_change(now).into_iter()
            .chain(self.next_activity_change(now))
            .chain(connecting)
            .chain(copies)
            .min()
    }

    pub fn owner_of(&self, scope: RecordScope, id: &str, now: Millis) -> Option<Owner> {
        let mut ownership = self.local.ownership.clone();
        if scope == RecordScope::Session && self.local.holds(id) {
            ownership.held.insert((scope, id.into()));
        }
        ownership.owner_of(scope, id, &self.roster, &self.announced, &self.reach, now)
    }

    /// What `key` (one of your other computers) last told this box of its agents.
    /// The most recent complete list (including accepted delta mail) of a peer.
    pub fn peer_sessions(&self, key: &ComputerKey) -> Option<&[Arc<lists::Session>]> {
        Some(&self.lists.get(key)?.value.sessions)
    }

    /// What a conversation on another of your computers does now, as that computer last told: whether
    /// it's at work, and since when it waits for the person. None where that isn't known: the
    /// computer is away, or hasn't told its list yet.
    pub fn peer_turn(&self, session: &str, now: Millis) -> Option<PeerTurn> {
        self.lists.iter().find_map(|(key, copy)| {
            let rows = &copy.value.sessions;
            let row = &rows[rows.binary_search_by(|row| row.id.as_str().cmp(session)).ok()?];
            if row.facts.away == Some(true) || self.copy_standing(*key, copy.seen, now).away() { return None; }
            let asked = copy.value.waiting.iter().find(|ask| ask.session == session && !ask.ask_for_bot);
            Some(PeerTurn { at_work: lists::at_work(&row.facts), asked: asked.and_then(|ask| ask.since.as_f64()).map(|at| at as i64) })
        })
    }

    /// Whether that computer last told that `session` waits for the person.
    /// A stopped conversation or one held at a usage limit cannot read its queue.
    pub fn peer_paused(&self, key: &ComputerKey, session: &str, now: Millis) -> bool {
        self.lists.get(key).is_some_and(|copy| {
            !self.copy_standing(*key, copy.seen, now).away()
                && copy.value.queues.iter().any(|row| row.session == session && row.queue.paused)
        })
    }

    pub fn peer_waits(&self, key: &ComputerKey, session: &str) -> bool {
        self.lists.get(key).is_some_and(|lists| lists.value.waiting.iter().any(|row| row.session == session))
    }

    /// Whether `session` of `peer` (none: this computer's) was made for a group chat and waits for the
    /// person: no list of sessions has it, so its group chat says so.
    pub fn asks_in_group_chat(&self, peer: Option<&ComputerKey>, session: &str) -> bool {
        let asks = lists::asks_in_group_chat;
        match peer {
            None => self.local.list.as_ref().and_then(|list| list.sessions.get(session)).is_some_and(|row| asks(&row.facts)),
            Some(key) => self.peer_sessions(key).into_iter().flatten().any(|row| row.id == session && asks(&row.facts)),
        }
    }

    pub fn announcement(&self, key: &str) -> Option<&crate::directory::Announcement> {
        self.announced.get(key)
    }

    pub fn confirmed_announcement(&self, key: &str) -> Option<&crate::directory::Announcement> {
        self.announcement(key).filter(|entry| entry.confirmed_this_run)
    }

    pub(crate) fn agent_moves_starting(&self) -> bool {
        self.served.contains(&"moves.agents") && !self.agent_moves
    }

    /// What this computer offers, as its other computers and its own Computers row judge it:
    /// everything its `kuvo/info` serves, with the peer capabilities only once they're ready.
    pub(crate) fn features(&self) -> Vec<&'static str> {
        let gated: [(&[&'static str], bool); 6] = [
            (&[crate::calls::FEATURE, crate::calls::ASK_TURN, "work.elsewhere.start", crate::calls::SWITCH_FEATURE, crate::calls::BOTS_FEATURE, crate::calls::AGENT_LOOK, crate::calls::DELETE_NAMED, crate::calls::JOB_ASKS, crate::calls::REQUESTED_BOTS, crate::calls::COMPUTERS_FEATURE, crate::calls::SETTINGS_FEATURE], self.work_calls),
            (
                &[
                    "moves",
                    "moves.check",
                    "moves.two-computers",
                    "letters-read",
                    crate::calls::HOW_IT_ENDED,
                    "data.session-notes",
                    "data.forward-evidence",
                ],
                self.transfers,
            ),
            (
                &["moves.agents", crate::moves::SIDE_CHATS_MOVE],
                self.agent_moves,
            ),
            (&["typed.submission-recovery"], self.submission_recovery),
            (
                &[
                    crate::memory_read::FEATURE,
                    crate::memory_read::SEARCH_FEATURE,
                    crate::memory_read::SEARCH_COPY,
                    crate::memory_read::PROJECT_REMOVAL_FEATURE,
                    crate::owner_read::FEATURE,
                ],
                self.conversation_search,
            ),
            // (Its lists carry its bots, read or not yet: a computer told otherwise sends its
            // own without theirs, and this one's copy of them loses them.)
            (&[lists::BOT_FEATURE], true),
        ];
        let mut features = self.served.to_vec();
        features.extend(crate::routes::FEATURES);
        // (The setup's values this release reads, so a computer keeps them from one that doesn't.)
        features.extend(SETUP_VALUES);
        features.push("box.atWork");
        if self.group_chats_enabled() {
            features.push(crate::GROUP_CHATS_PEER);
        }
        // Peer mail capabilities, not new client route features.
        features.push(crate::setup_lists::LIST_DELTA_FEATURE);
        features.push(delta::REVISION);
        features.push(delta::CHECK);
        features.push(delta::ROWS);
        features.push(delta::FIELDS);
        features.push(delta::CHAIN);
        features.push("line.plan-hint");
        if self.served.contains(&"account.plans") {
            features.push(crate::setup_lists::RENTAL_PLACES);
        }
        features.push(AGENTS_REVISION);
        features.push(AGENTS_DELTA);
        features.push(relay::still::FEATURE);
        features.push(ARCHIVE_REVISION);
        features.push(ACTIVITY_REVISIONS);
        features.push(crate::copy_delta::FEATURE);
        features.push(crate::moves::MOVE_DELTAS);
        features.push(crate::parts::LONG_FEATURE);
        features.push(USAGE_FALLBACK_REVISION);
        features.push(USAGE_ON_DEMAND);
        features.push(crate::session_follow::TOGETHER_FEATURE);
        features.push(kuvo_wire::mail::BYTES);
        features.push(kuvo_wire::mail::PACKED);
        features.push(crate::ownership::TELLS_HELD);
        if self.submission_recovery {
            features.push(crate::ownership::CHECK_HELD);
        }
        features.push(lists::accounts::FEATURE);
        features.push(lists::asked::FEATURE);
        features.push(crate::outbox::LETTER_PARTS);
        // (Edits held for a bot here are taken, its effort and its job's two fields too.)
        features.extend([BOT_DELETE_CHECK, "bots.held", "bots.effort", "bots.job-fields"]);
        // (A paired device's change for a record kept here, sent on by another computer with its
        // grant, is decided here once for its operation.)
        features.extend(["data.queued-device-authority", "data.scoped-forward"]);
        // (Messages held for a conversation here are taken as owner requests, and as the
        // earlier Kuvo sends them: its drafts and the messages it holds.)
        features.extend([kuvo_engine::OWNER_REQUESTS, "typed.delivery", "typed.draft"]);
        // Peer-only capability: this computer keeps Library and Outputs copies until a change,
        // and marks them away from reach, not from the age of their content.
        features.extend([
            "library",
            "line.merged-library",
            "line.merged-outputs",
            "data.library-change-copy",
        ]);
        // (The same for the reads of its conversations: held back while it starts, not missing.)
        let reads_starting = !self.conversation_search && features.contains(&crate::memory_read::FEATURE);
        features.retain(|name| !gated.iter().any(|(names, _)| names.contains(name)));
        if reads_starting {
            features.push(crate::memory_read::STARTING);
        }
        for (names, ready) in gated {
            if ready {
                features.extend(names);
            }
        }
        // A capability withheld until its worker is attached is not evidence of an old
        // release. Tell peers which move capabilities are still coming up.
        if self.served.contains(&"moves") && !self.transfers {
            features.push(crate::moves::STARTING);
        }
        if self.agent_moves_starting() {
            features.push(crate::moves::AGENTS_STARTING);
        }
        if !self.local.knows_its_own() {
            features.push(SESSIONS_STARTING);
        }
        features.retain(|name| !NOT_TOLD.contains(name));
        features.sort_unstable_by_key(|name| (!told_first(name), *name));
        features.dedup();
        features
    }

    fn work_bot(&self, id: &str, facts: &lists::Facts) -> Option<String> {
        lists::LocalList::work_bot(
            id,
            facts,
            self.local.bots.iter().flatten().filter_map(|(id, bot)| {
                if bot.unfinished == Some(true) {
                    return None;
                }
                Some((id.as_str(), bot.session.as_str(), bot.name.as_deref()?))
            }),
        )
        .or_else(|| self.peer_work_bot(facts))
    }

    pub(crate) fn at_work(&self) -> Vec<GetKuvoComputersStatus200ComputersItemAtWorkItem> {
        let Some(list) = &self.local.list else {
            return vec![];
        };
        list.working()
            .into_iter()
             .map(|(id, facts)| {
                let mut row = list.work_session(id, facts, self.work_bot(id, facts));
                if let Some(work) = list.sessions.get(id) {
                    row.agent = work.work_provider.as_deref().and_then(|provider| {
                        kuvo_agents::accounts::Provider::of_model(provider).map(|provider| provider.kind.display_name().into())
                    });
                    row.since.clone_from(&work.work_since);
                }
                if facts.kind == lists::Kind::Bot {
                    row.bot_id = self.local.bots.as_ref().and_then(|bots| bots.iter().find(|(_, bot)| bot.session == *id).map(|(id, _)| id.clone()));
                }
                row
            })
            .collect()
    }

    pub(crate) fn asking(&self) -> Vec<kuvo_protocol::routes::types::GetKuvoBoxAtWorkStatus200AskingItem> {
        self.local.list.as_ref().map_or_else(Vec::new, |list| {
            list.asking(|id, facts| self.work_bot(id, facts))
        })
    }

    pub fn group_chats_enabled(&self) -> bool {
        self.served.contains(&kuvo_protocol::group_chats::FEATURE)
    }

    /// The same bot face used by the sidebar, even when the bot isn't a candidate for a new chat.
    pub fn bot_look(&self, computer: &str, id: &str) -> Option<crate::directory::Look> {
        if computer == self.roster.local().id {
            return self.local.bots.as_ref()?.get(id)?.look.as_ref().and_then(crate::directory::Look::of);
        }
        self.announcement(computer)?.list.iter()
            .find(|a| a.kind == AgentKind::Bot && a.id.as_deref() == Some(id))?.look.clone()
    }

    /// Use the same public directory for the local picker as for another
    /// computer. Never offer a held, private or legacy seat conversation.
    pub fn group_chat_candidates(&self, key: Option<&ComputerKey>) -> Vec<AnnouncedAgent> {
        let (agents, sessions) = match key {
            Some(key) => (self.told_agents(key), self.peer_sessions(key)),
            None => (self.announced_agents(), self.local_lists.as_ref().map(|list| list.sessions.as_slice())),
        };
        let hidden: std::collections::HashSet<_> = sessions.into_iter().flatten()
            .filter(|row| row.facts.archived == Some(true) || row.facts.away == Some(true)
                || row.facts.parent.is_some() || row.actions.is_empty()
                || matches!(row.facts.kind, lists::Kind::Hidden | lists::Kind::Subagent | lists::Kind::Seat))
            .map(|row| &row.id).collect();
        agents.into_iter().filter(|agent| agent.unfinished != Some(true)
            && !hidden.contains(&agent.session)).collect()
    }

    /// The agents here that take messages now.
    pub(crate) fn announced_agents(&self) -> Vec<AnnouncedAgent> {
        self.agents_here(false)
    }

    /// The agents your other computers are told of: those, and the bots on their way to another
    /// computer, until that one is heard listing them (`Bots::peer_activity`). They stay in
    /// every list for the whole move.
    pub(crate) fn told_agents_here(&self, now: Millis) -> Vec<AnnouncedAgent> {
        let mut agents = self.agents_here(true);
        let Some(list) = &self.local.list else { return agents };
        let left = self.local.bots.iter().flatten().filter(|(_, bot)| {
            !list.sessions.contains_key(&bot.session)
                && self.moved(&bot.session, now).is_some_and(|to| self.roster.here.is_none_or(|here| encode(&here) != to))
        });
        let left: Vec<_> = left.filter_map(|(id, bot)| announced_bot(id, bot, bot.name.clone()?)).collect();
        agents.splice(0..0, left);
        agents.truncate(crate::directory::MOST_TOLD);
        agents
    }

    fn agents_here(&self, moving: bool) -> Vec<AnnouncedAgent> {
        let mut agents = vec![];
        if let Some(lists) = &self.local_lists {
            let mut sessions: Vec<_> = lists
                .sessions
                .iter()
                .filter(|row| {
                    row.facts.parent.is_none()
                        && row.facts.archived != Some(true)
                        && (!row.actions.is_empty() || moving && self.moves_away(row))
                })
                .collect();
            sessions.sort_by(|a, b| {
                b.facts
                    .updated
                    .as_f64()
                    .unwrap_or_default()
                    .total_cmp(&a.facts.updated.as_f64().unwrap_or_default())
            });
            // (This computer's bots first, the latest first among them: the list is cut from its
            // end, here, in a full mail and by the computer that takes it, and a bot left out of
            // it reads there as deleted. One that only works in a bot's folder isn't one.)
            let (bots, others): (Vec<_>, Vec<_>) = sessions.into_iter().partition(|row| {
                row.facts.kind == lists::Kind::Bot
                    && self.local.bots.as_ref().is_none_or(|bots| {
                        bots.values().any(|bot| bot.session == row.id)
                    })
            });
            agents = bots
                .into_iter()
                .chain(others)
                .filter_map(|row| {
                    // (A bot by its id and what this box has of it: its look and job.)
                    let bot = (row.facts.kind == lists::Kind::Bot)
                        .then(|| {
                            self.local
                                .bots
                                .as_ref()?
                                .iter()
                                .find(|(_, bot)| bot.session == row.id)
                        })
                        .flatten();
                    // A conversation can outlive its bot while deletion finishes.
                    // Only the current bot list can confirm the bot's identity.
                    if row.facts.kind == lists::Kind::Bot && self.local.bots.is_some() && bot.is_none() {
                        return None;
                    }
                    let id = bot.map(|(id, _)| id.clone()).or_else(|| row.facts.bot.clone());
                    let bot = bot.map(|(_, bot)| bot);
                    let is_bot = row.facts.kind == lists::Kind::Bot;
                    Some(AnnouncedAgent {
                        session: row.id.clone(),
                        name: match bot.and_then(|bot| bot.name.as_ref()).or(row.facts.title.as_ref()) {
                            Some(name) => name.clone(),
                            None if is_bot => return None,
                            None => "New session".into(),
                        },
                        kind: if is_bot {
                            AgentKind::Bot
                        } else {
                            AgentKind::Session
                        },
                        id,
                        look: bot
                            .and_then(|bot| bot.look.as_ref())
                            .and_then(crate::directory::Look::of),
                        about: bot
                            .and_then(|bot| bot.job.clone())
                            .filter(|job| !job.is_empty()),
                        project: (!is_bot).then(|| project_name(lists, &row.facts)).flatten(),
                        machine: None,
                        marketplace_agent: bot
                            .and_then(|bot| bot.marketplace_agent.as_deref())
                            .filter(|agent| crate::directory::valid_marketplace_agent(agent))
                            .map(str::to_owned),
                        unfinished: bot.and_then(|bot| bot.unfinished),
                        primary_setup: bot.and_then(|bot| bot.primary_setup.clone()),
                        primary_onboarding_done: bot.and_then(|bot| bot.primary_onboarding_done),
                    })
                })
                .take(120)
                .collect();
        }
        agents
    }

    /// The conversations in `before` that aren't in this computer's list any more because they moved.
    pub(crate) fn note_left(&mut self, before: &lists::Local, now: Millis) {
        let (Some(was), Some(list)) = (&before.list, &self.local.list) else { return };
        let (_, gone) = list.sessions.changed_since(&was.sessions, Arc::ptr_eq);
        let left: Vec<_> = gone.into_iter()
            .filter(|id| self.moved(id, now).is_some_and(|to| self.roster.here.is_none_or(|here| encode(&here) != to)))
            .filter_map(|id| Some((id.clone(), (Arc::clone(was.sessions.get(id)?), now))))
            .collect();
        if !left.is_empty() {
            Arc::make_mut(&mut self.left).extend(left);
        }
    }

    /// Those of `left` still to be listed here.
    pub(crate) fn still_left(&self, now: Millis) -> impl Iterator<Item = (&String, &Arc<lists::LocalSession>)> {
        self.left.iter()
            .filter(move |(id, (_, at))| now.saturating_sub(*at) < LEFT_AT_MOST
                && self.local.list.as_ref().is_none_or(|list| !list.sessions.contains_key(*id))
                && !self.lists.values().any(|copy| copy.value.sessions.iter().any(|row| row.id == **id)))
            .map(|(id, (row, _))| (id, row))
    }

    pub(crate) fn forget_left(&mut self, now: Millis) {
        if self.left.is_empty() {
            return;
        }
        let still: std::collections::BTreeSet<String> = self.still_left(now).map(|(id, _)| id.clone()).collect();
        if still.len() < self.left.len() {
            Arc::make_mut(&mut self.left).retain(|id, _| still.contains(id));
        }
    }

    /// Whether it's the conversation of a bot listed here that a move holds.
    fn moves_away(&self, row: &lists::Session) -> bool {
        row.facts.kind == lists::Kind::Bot
            && self.local.bots.as_ref().is_some_and(|bots| bots.values().any(|bot| bot.session == row.id))
    }

    /// The computer a conversation went to and when (none: it's going now), as the moves this
    /// one knows of say.
    pub fn moved_to(&self, session: &str, now: Millis) -> Option<(String, Option<Millis>)> {
        self.move_address(session, now, &self.local.ownership)
    }

    /// The computer `computer` last said a conversation went to from there, and when: a bot it
    /// still tells of, it tells of only until that one does.
    pub fn sent_on(&self, computer: &str, session: &str) -> Option<(String, Millis)> {
        self.announced.get(computer)?.moved.iter()
            .filter(|hint| hint.session == session && hint.key != computer)
            .max_by_key(|hint| hint.at)
            .map(|hint| (hint.key.clone(), hint.at))
    }

    pub(crate) fn moved(&self, id: &str, now: Millis) -> Option<String> {
        self.moved_with(id, now, &self.local.ownership)
    }

    pub(crate) fn moved_with(
        &self,
        id: &str,
        now: Millis,
        ownership: &Ownership,
    ) -> Option<String> {
        self.move_address(id, now, ownership).map(|(key, _)| key)
    }

    pub(crate) fn move_address(
        &self,
        id: &str,
        now: Millis,
        ownership: &Ownership,
    ) -> Option<(String, Option<Millis>)> {
        let recorded = ownership.journal.get(&(RecordScope::Session, id.into()));
        let recorded_key = || {
            recorded.map(|location| {
                let key = &location.key;
                (
                    encode(ownership.replacements.get(key).unwrap_or(key)),
                    location.departed_at,
                )
            })
        };
        if self.local.holds(id) || recorded.is_some_and(|location| location.departed_at.is_none()) {
            return recorded_key();
        }
        let since = recorded.and_then(|location| location.departed_at);
        self.roster
            .members
            .iter()
            .filter_map(|peer| self.announced.get(&encode(&peer.key)))
            .flat_map(|entry| &entry.moved)
            .filter(|hint| {
                hint.session == id
                    && since.is_none_or(|at| hint.at >= at)
                    && now.saturating_sub(hint.at) < crate::moves::ROUTING_FOR
            })
            .max_by_key(|hint| hint.at)
            .map(|hint| (hint.key.clone(), Some(hint.at)))
            .or_else(recorded_key)
    }

    pub(crate) fn lists_owner(&self, id: &str, computer: &str, now: Millis) -> bool {
        self.moved(id, now).is_none_or(|owner| owner == computer)
    }
}

/// A bot of this computer whose conversation has left its list, as the others are told of it.
fn announced_bot(id: &str, bot: &lists::BotActivity, name: String) -> Option<AnnouncedAgent> {
    (!bot.session.is_empty()).then(|| AnnouncedAgent {
        session: bot.session.clone(),
        name,
        kind: AgentKind::Bot,
        id: Some(id.to_owned()),
        look: bot.look.as_ref().and_then(crate::directory::Look::of),
        about: bot.job.clone().filter(|job| !job.is_empty()),
        project: None,
        machine: None,
        marketplace_agent: None,
        unfinished: bot.unfinished,
        primary_setup: bot.primary_setup.clone(),
        primary_onboarding_done: bot.primary_onboarding_done,
    })
}

pub(super) fn system_name() -> Option<Arc<str>> {
    match std::env::consts::OS {
        "macos" => {
            let plist = fs::read_to_string("/System/Library/CoreServices/SystemVersion.plist").ok();
            let version = plist.as_deref().and_then(|text| {
                text.split_once("<key>ProductVersion</key>")?
                    .1
                    .trim_start()
                    .strip_prefix("<string>")?
                    .split_once("</string>")
                    .map(|(version, _)| version)
                    .filter(|version| {
                        !version.is_empty() && version.len() <= 40 && !version.contains('<')
                    })
            });
            Some(version.map_or_else(
                || "macOS".into(),
                |version| format!("macOS {version}").into(),
            ))
        }
        "linux" => {
            let release = fs::read_to_string("/etc/os-release").ok();
            let name = release.as_deref().and_then(|text| {
                let value = text
                    .lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
                let value = value
                    .strip_prefix('"')
                    .and_then(|value| value.strip_suffix('"'))
                    .unwrap_or(value);
                (!value.is_empty() && value.encode_utf16().count() <= 80 && !value.contains('"'))
                    .then_some(value)
            });
            Some(name.unwrap_or("Linux").into())
        }
        // (Said plainly, so your other computers name it too: Computers, a feedback form.)
        "windows" => Some("Windows".into()),
        _ => None,
    }
}
