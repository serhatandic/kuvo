//! The bots of your other computers, as each last told this box (`elsewhere` in `kuvo/bots`,
//! PROTOCOL.md, `bots.elsewhere`): what this box already hears from its peers (their agents), as a
//! list a client can draw.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Mutex,
};

use kuvo_peers::{
    directory::{AnnouncedAgent, Look},
    lists::{BotActivity, BotsTold},
    reach::{Millis, Standing},
    session::ComputerKind,
    setup_lists::View,
};
use kuvo_wire::keys::encode;
use serde_json::{Map, Value, json};

use super::{
    here::BotHere,
    list::{Deletes, delete_lines},
};

/// A bot one of your other computers lists, as that computer last told this box.
pub struct Elsewhere {
    pub id: String,
    pub session: String,
    pub name: String,
    pub look: Option<Look>,
    pub job: Option<String>,
    /// The computer it lives on: its key, its name as a client shows it, and its kind.
    pub key: String,
    pub computer: String,
    pub kind: ComputerKind,
    pub deletes: Vec<Deletes>,
    pub standing: Standing,
    /// What it's doing, as its computer's lists last said, where they said it of this conversation.
    pub activity: Option<BotActivity>,
    /// Its making never finished there: there only to be deleted.
    pub unfinished: bool,
    pub primary_setup: Option<String>,
    pub primary_onboarding_done: Option<bool>,
}

/// Where a deleted bot's folder ends up on `computer`, as it said: the Finder's Trash, or Kuvo
/// Code's own trash folder there; one that hasn't (from before it did) is said both ways.
fn folder_goes(computer: &str, trash: Option<&str>) -> String {
    match trash {
        Some("trash") => format!("goes to the Trash on {computer}"),
        Some(_) => format!("goes to Kuvo’s trash folder on {computer}"),
        None => format!("goes to the Trash on {computer}, or to Kuvo’s trash folder there"),
    }
}

/// A bot that lived here and moved, as this computer last had it, until the computer it went to
/// is heard listing it.
pub(super) struct Left {
    pub id: String,
    /// The key of the computer it went to.
    pub to: String,
    pub activity: BotActivity,
}

/// What this box knows beside what your other computers told it: its own bots as listed now, those
/// a move is bringing here, and those that just left.
pub(super) struct Known<'a> {
    pub run: &'a Path,
    pub bots: &'a Path,
    pub here: &'a BTreeSet<String>,
    pub arriving: &'a [String],
    pub left: &'a [Left],
    pub places: &'a Mutex<Places>,
}

/// Where each bot two computers may tell of was last shown, and which of them told of it then.
#[derive(Default)]
pub(super) struct Places(BTreeMap<String, Place>);

struct Place {
    on: String,
    tellers: BTreeSet<String>,
}

impl Places {
    /// Which of `tellers` (each with when it was last heard) has a bot of which no move is known.
    /// Its new computer begins to tell of it while its old one still does, and it stays there
    /// whichever of them is heard from next.
    fn on(&self, id: &str, tellers: &[(&str, Millis)]) -> Option<String> {
        let latest = |among: &mut dyn Iterator<Item = &(&str, Millis)>| {
            among.copied().reduce(|last, each| if each.1 > last.1 { each } else { last }).map(|(key, _)| key.to_owned())
        };
        let Some(place) = self.0.get(id) else { return latest(&mut tellers.iter()) };
        latest(&mut tellers.iter().filter(|(key, _)| !place.tellers.contains(*key)))
            .or_else(|| tellers.iter().any(|(key, _)| *key == place.on).then(|| place.on.clone()))
            .or_else(|| latest(&mut tellers.iter()))
    }
}

/// The bots your other computers list, each once; one that lives here is this box's own, whatever
/// another still says. One that moves is its old computer's until its new one has it, then its new
/// one's, also where only the old one (or this one) has said it so far. Of one two of them list
/// with no move known, the one that began to last counts (`Places`). By computer, as this box knows
/// them, then as each listed its own.
pub(super) fn bots_elsewhere(view: &View, known: &Known<'_>, now: Millis) -> Vec<Elsewhere> {
    let told = view.bots_told(now);
    let keys: Vec<String> = told.iter().map(|computer| encode(&computer.computer.key)).collect();
    let own = view.roster.here.map(|key| encode(&key));
    let mut listers: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (at, computer) in told.iter().enumerate() {
        for bot in &computer.bots {
            listers.entry(bot.id.as_deref().unwrap_or_default()).or_default().push(at);
        }
    }
    let mut places = known.places.lock().expect("where bots were shown");
    let mut shown = BTreeMap::new();
    let mut listed = Vec::new();
    for (at, computer) in told.iter().enumerate() {
        for bot in &computer.bots {
            let id = bot.id.as_deref().unwrap_or_default();
            // (One a computer names twice is told once: taken out when it's listed.)
            let Some(tellers) = listers.get(id) else { continue };
            if known.here.contains(id) {
                continue;
            }
            let arriving = known.arriving.iter().any(|each| each == id);
            let gone_to = kuvo_peers::moves::bot_gone_to(known.run, id, &bot.session);
            if !arriving && gone_to.is_none() && BotHere::read(known.bots, id).is_some() {
                continue;
            }
            let Some((on, teller)) = owner(view, &told, &keys, tellers, bot, gone_to, &places, now) else {
                continue;
            };
            if teller != at || (!arriving && own.is_some() && own == on) {
                continue;
            }
            let on = on.filter(|_| !arriving).and_then(|on| keys.iter().position(|key| *key == on)).unwrap_or(at);
            shown.insert(id.to_owned(), Place { on: keys[on].clone(), tellers: tellers.iter().map(|at| keys[*at].clone()).collect() });
            listers.remove(id);
            let activity = [on, at].into_iter().chain(0..told.len())
                .filter_map(|at| told[at].activity?.get(id))
                .chain(known.left.iter().filter(|left| left.id == id).map(|left| &left.activity))
                .find(|activity| activity.session == bot.session)
                .cloned();
            listed.push(Elsewhere::on(&told[on], bot, activity));
        }
    }
    places.0 = shown;
    drop(places);
    for left in known.left {
        if known.here.contains(&left.id) || listed.iter().any(|bot| bot.id == left.id) {
            continue;
        }
        if let Some(on) = keys.iter().position(|key| *key == left.to) {
            let activity = &left.activity;
            listed.push(Elsewhere {
                id: left.id.clone(),
                session: activity.session.clone(),
                name: activity.name.clone().unwrap_or_default(),
                look: activity.look.as_ref().and_then(Look::of),
                job: activity.job.clone().filter(|job| !job.is_empty()),
                unfinished: activity.unfinished == Some(true),
                primary_setup: activity.primary_setup.clone(),
                primary_onboarding_done: activity.primary_onboarding_done,
                ..Elsewhere::at(&told[on], Some(activity.clone()))
            });
        }
    }
    listed
}

/// How long the computer a bot went to may be heard from without its list naming the bot yet (ms).
pub(super) const NAMES_IT_WITHIN: Millis = 30_000;

/// The key of the computer a bot lives on (none: the one that tells of it), and which of `tellers`
/// told of it. A computer that sent it on tells of it only until its new one does: once that one
/// was heard without it, the bot isn't there any more either (deleted, or gone on).
fn owner(
    view: &View,
    told: &[BotsTold<'_>],
    keys: &[String],
    tellers: &[usize],
    bot: &AnnouncedAgent,
    gone_to: Option<(String, Option<Millis>)>,
    places: &Places,
    now: Millis,
) -> Option<(Option<String>, usize)> {
    let session = bot.session.as_str();
    let latest = |among: &mut dyn Iterator<Item = usize>| {
        among.reduce(|last, each| if told[each].heard > told[last].heard { each } else { last })
    };
    // (Its move from here still finishing, then the latest move any computer told of.)
    let (finishing, gone_to) = match gone_to {
        Some((key, None)) => (Some((key, None)), None),
        gone_to => (None, gone_to),
    };
    let went = finishing.or_else(|| view.moved_to(session, now)).or(gone_to);
    if let Some((key, _)) = &went
        && let Some(on) = keys.iter().position(|each| each == key).filter(|on| tellers.contains(on))
    {
        return Some((Some(key.clone()), on));
    }
    let sent_on = |at: usize| view.sent_on(&keys[at], session);
    if !matches!(went, Some((_, None)))
        && let staying = tellers.iter().copied().filter(|at| sent_on(*at).is_none())
            .map(|at| (keys[at].as_str(), told[at].heard)).collect::<Vec<_>>()
        && let Some(on) = places.on(bot.id.as_deref().unwrap_or_default(), &staying)
        && let Some(at) = keys.iter().position(|key| *key == on)
    {
        return Some((None, at));
    }
    let at = latest(&mut tellers.iter().copied())?;
    let (key, since) = went.or_else(|| sent_on(at).map(|(key, at)| (key, Some(at))))?;
    let without = keys.iter().position(|each| *each == key)
        .is_some_and(|on| since.is_some_and(|since| told[on].heard > since + NAMES_IT_WITHIN));
    (!without).then_some((Some(key), at))
}

impl Elsewhere {
    /// A row of `computer`, of no bot yet.
    fn at(computer: &BotsTold<'_>, activity: Option<BotActivity>) -> Self {
        let name = &computer.computer.name;
        Self {
            id: String::new(),
            session: String::new(),
            name: String::new(),
            look: None,
            job: None,
            key: encode(&computer.computer.key),
            computer: name.clone(),
            kind: computer.computer.kind,
            // (Its wake-ups aren't told between computers: said without a count.)
            deletes: delete_lines(name, folder_goes(name, computer.trash), None),
            standing: computer.standing,
            activity,
            unfinished: false,
            primary_setup: None,
            primary_onboarding_done: None,
        }
    }

    fn on(computer: &BotsTold<'_>, bot: &AnnouncedAgent, activity: Option<BotActivity>) -> Self {
        Self {
            id: bot.id.clone().unwrap_or_default(),
            session: bot.session.clone(),
            name: bot.name.clone(),
            look: bot.look.clone(),
            job: bot.about.clone(),
            unfinished: bot.unfinished == Some(true),
            primary_setup: bot.primary_setup.clone(),
            primary_onboarding_done: bot.primary_onboarding_done,
            ..Self::at(computer, activity)
        }
    }

    /// As `kuvo/bots` says it: away with when it was last heard from, or switching to a new
    /// release; and what it's doing as its computer said.
    pub fn said(&self) -> Value {
        let mut said = Map::new();
        said.insert("id".into(), json!(self.id));
        said.insert("session".into(), json!(self.session));
        said.insert("name".into(), json!(self.name));
        if let Some(look) = &self.look {
            said.insert("look".into(), json!(look));
        }
        if let Some(job) = &self.job {
            said.insert("job".into(), json!(super::primary::shown(&self.id, job)));
        }
        said.insert("box".into(), json!(self.key));
        said.insert("computer".into(), json!(self.computer));
        said.insert("kind".into(), json!(self.kind));
        said.insert("deletes".into(), json!(self.deletes));
        if self.unfinished {
            said.insert("unfinished".into(), json!(true));
        }
        match self.standing {
            Standing::Away { last_seen } => {
                said.insert("away".into(), json!(true));
                if let Some(seen) = last_seen {
                    said.insert("lastSeen".into(), json!(seen));
                }
            }
            Standing::Updating => {
                said.insert("updating".into(), json!(true));
            }
            Standing::Live => {}
        }
        if let Some(activity) = &self.activity {
            let mut now = json!(activity.now);
            super::now::at_work_first(&mut now);
            said.insert("now".into(), now);
            if let Some(reply) = &activity.last_reply {
                said.insert("lastReply".into(), json!(reply));
            }
            if let Some(first) = &activity.first {
                said.insert("first".into(), json!(first));
            }
            if let Some(paused) = activity.paused {
                said.insert("paused".into(), json!(paused));
            }
            if let Some(wakes) = &activity.wakes {
                said.insert("wakes".into(), json!(wakes));
            }
        }
        Value::Object(said)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A move seen from a third computer that isn't told of it: its old computer and its new one
    /// both tell of the bot for a moment, and either may be heard from last.
    #[test]
    fn a_moved_bot_never_goes_back_to_the_computer_it_left_for_being_heard_from_last() {
        let mut places = Places::default();
        let mut hear = |tellers: &[(&str, Millis)]| {
            let on = places.on("bot_far1", tellers).unwrap();
            places.0.insert("bot_far1".into(), Place { on: on.clone(), tellers: tellers.iter().map(|(key, _)| (*key).to_owned()).collect() });
            on
        };
        assert_eq!(hear(&[("studio", 1)]), "studio");
        assert_eq!(hear(&[("studio", 3), ("lab", 2)]), "lab");
        assert_eq!(hear(&[("studio", 4), ("lab", 2)]), "lab");
        assert_eq!(hear(&[("lab", 5)]), "lab");
        // Back again, and a move that was given up.
        assert_eq!(hear(&[("studio", 6), ("lab", 7)]), "studio");
        assert_eq!(hear(&[("lab", 8)]), "lab");
    }

    #[test]
    fn reply_crosses_the_existing_peer_list_and_both_bot_routes() {
        use kuvo_protocol::routes::{get_kuvo_bots, get_kuvo_bots_events};
        let now = json!({"working":0,"asking":0,"state":"idle","since":5});
        let activity: BotActivity = serde_json::from_value(json!({
            "session":"ses_far","now":now,"lastReply":"The backup finished.",
            "first":{"state":"done","words":"Its first work is done.","result":"The backup finished."}
        })).unwrap();
        let remote = Elsewhere {
            id: "bot_far1".into(), session: "ses_far".into(), name: "Far".into(),
            look: None, job: None, key: "key_studio".into(), computer: "Studio".into(),
            kind: ComputerKind::Mac, deletes: Vec::new(), standing: Standing::Live,
            activity: Some(serde_json::from_value(json!(activity)).unwrap()),
            unfinished: false, primary_setup: None, primary_onboarding_done: None,
        };
        let mut row = remote.said();
        kuvo_protocol::bot_words::word(&mut row, true, 10.);
        let list = json!({"bots":[{
            "id":"bot_home","session":"ses_home","name":"Home","job":"","jobDetails":"",
            "look":{"color":"sky","shape":"round","face":"calm"},"paused":false,
            "watching":0,"agents":false,"folder":"bots/home","deletes":[],
            "lastReply":"All done."
        }],"elsewhere":[row]});
        let get: get_kuvo_bots::Status200 = serde_json::from_value(list.clone()).unwrap();
        let event: get_kuvo_bots_events::Status200 = serde_json::from_value(list).unwrap();
        for copy in [json!(get), json!(event)] {
            assert_eq!(copy["bots"][0]["lastReply"], "All done.");
            assert_eq!(copy["elsewhere"][0]["lastReply"], "The backup finished.");
            assert_eq!(copy["elsewhere"][0]["first"]["result"], "The backup finished.");
        }
    }

    /// Another computer's bot at work that its box (beta.61) says is blocked, as it ranked a
    /// failed session above work: at work here (#5678). One really stopped stays stopped.
    #[test]
    fn a_bot_at_work_that_its_older_computer_says_is_blocked_is_at_work_here() {
        let told = |now: Value| {
            Elsewhere {
                id: "bot_far1".into(),
                session: "ses_far".into(),
                name: "Far".into(),
                look: None,
                job: None,
                key: "key_studio".into(),
                computer: "Studio".into(),
                kind: ComputerKind::Mac,
                deletes: Vec::new(),
                standing: Standing::Live,
                activity: Some(
                    serde_json::from_value(json!({ "session": "ses_far", "now": now }))
                        .expect("its activity"),
                ),
                unfinished: false,
                primary_setup: None,
                primary_onboarding_done: None,
            }
            .said()["now"]
                .clone()
        };
        let working = told(
            json!({"working": 1, "asking": 0, "blocked": 1, "blockedBy": "error", "state": "blocked", "since": 5}),
        );
        assert_eq!(working["state"], "working");
        assert_eq!(
            working["blockedBy"], "error",
            "what it says besides is said as it was"
        );
        let stopped = told(
            json!({"working": 0, "asking": 0, "blocked": 1, "blockedBy": "limit", "state": "blocked", "since": 5}),
        );
        assert_eq!(stopped["state"], "blocked");
    }

    #[test]
    fn deleting_a_bot_elsewhere_says_where_its_folder_goes_as_its_computer_told() {
        let folder = |trash| {
            delete_lines("Studio", folder_goes("Studio", trash), None)
                .into_iter()
                .map(|line| (line.what, line.words))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            folder(Some("trash"))[1].1,
            "Its folder, with its memory and what it made there, goes to the Trash on Studio."
        );
        assert_eq!(
            folder(Some("kuvo"))[1].1,
            "Its folder, with its memory and what it made there, goes to Kuvo’s trash folder on Studio."
        );
        let unsaid = folder(None);
        assert_eq!(
            unsaid[1].1,
            "Its folder, with its memory and what it made there, goes to the Trash on Studio, or to Kuvo’s trash folder there."
        );
        // (Its wake-ups aren't told between computers: said without a count.)
        assert_eq!(
            unsaid.iter().map(|(what, _)| *what).collect::<Vec<_>>(),
            ["conversation", "folder", "wakes", "groups", "sessions"]
        );
        assert_eq!(unsaid[2].1, "Its wake-ups and watches are cancelled.");
    }
}
