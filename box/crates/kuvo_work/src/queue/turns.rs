//! What an item shows while the sessions on it work or ask. A turn changes nothing of the item:
//! every computer hears of the turns with the session lists, and works out the same from them.
//!
//! A session on an item (`view::on_it`) that's at work shows it In progress, and one that waits for
//! the person shows Needs you. The item keeps its own status under that, and shows it again once
//! nobody's at it. Needs you, In review, Done and Canceled are somebody's word on it, and always
//! shown. So is a status chosen while a session was at it, until that session's next turn: `held`
//! on its link says when it was chosen, and the session's own computer, which alone knows when a
//! turn begins, takes it away (`StartLink::turn_began`). Of a session nothing is known of now (its
//! computer is away, or its list hasn't arrived), nothing is worked out.

use super::{sessions::Sessions, store::{Item, Items}, view::on_it};
use kuvo_engine::{Engine, LocalSessions};
use kuvo_peers::setup_lists::Reader;
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};

pub(super) const HELD: &str = "held";

#[derive(Clone)]
pub(super) struct Turns {
    engine: Engine,
    sessions: LocalSessions,
    peers: Reader,
    home: PathBuf,
}

/// What a session does now.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Doing {
    pub works: bool,
    /// Since when it waits for the person.
    pub asks: Option<i64>,
}

/// What an item shows in place of the status it keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Covered {
    pub status: &'static str,
    pub asked: Option<i64>,
}

/// What every session does at one moment. None for one nothing is known of.
pub(super) struct Now<'a>(Box<dyn Fn(&str) -> Option<Doing> + 'a>);

impl Turns {
    pub fn new(engine: Engine, sessions: LocalSessions, peers: Reader, home: PathBuf) -> Self {
        Self { engine, sessions, peers, home }
    }

    /// `working`: the session whose call this is, at work whatever the lists say yet.
    pub fn now<'a>(&'a self, working: Option<&'a str>) -> Now<'a> {
        let (local, running) = (Sessions::read(&self.sessions), self.engine.running_sessions());
        let (peers, now) = (self.peers.view(), self.peers.now());
        Now(Box::new(move |session| {
            let here = local.row(session).filter(|row| !row.flag("away")).map(|row| Doing {
                works: local.at_work(session) || running.contains(session),
                asks: local.asks(&row),
            });
            let known = here.or_else(|| peers.peer_turn(session, now).map(|turn| Doing { works: turn.at_work, asks: turn.asked }));
            if working == Some(session) {
                return Some(Doing { works: true, ..known.unwrap_or_default() });
            }
            known
        }))
    }

    /// Whether the person lets sessions work from the queue by themselves.
    pub fn followed(&self) -> bool {
        kuvo_store::queue_preferences::read_use_work_queue(&self.home).unwrap_or(false)
    }
}

impl Now<'_> {
    pub fn of(&self, session: &str) -> Option<Doing> {
        (self.0)(session)
    }

    /// None: it shows its own.
    pub fn covers(&self, item: &Item) -> Option<Covered> {
        let open = matches!(item.status.as_str(), "todo" | "backlog" | "waiting");
        if item.removed.is_some() || !(open || item.status == "in-progress") {
            return None;
        }
        let (mut works, mut asked) = (false, None);
        for link in &item.sessions {
            // (The quick look first: most items' sessions do nothing now.)
            let Some(doing) = link["session"].as_str().and_then(|id| self.of(id)).filter(|doing| *doing != Doing::default()) else { continue };
            let held = link[HELD].as_i64();
            if open && held.is_some() || !on_it(item, link) { continue; }
            works |= doing.works;
            // (Moved on while it asked: only what it asks since then.)
            asked = asked.max(doing.asks.filter(|at| held.is_none_or(|held| *at > held)));
        }
        match asked {
            Some(_) => Some(Covered { status: "needs-you", asked }),
            None => (open && works).then_some(Covered { status: "in-progress", asked: None }),
        }
    }
}

/// These items as they show: the ones that show another status than they keep, copied with it.
pub(super) fn shown(turns: &Turns, items: Items) -> Items {
    let covered = covered(turns, &items);
    if covered.is_empty() { return items; }
    let mut all = items.as_ref().clone();
    for (at, covered) in covered {
        show(Arc::make_mut(&mut all[at]), covered);
    }
    Arc::new(all)
}

pub(super) fn show(item: &mut Item, covered: Covered) {
    let own = std::mem::replace(&mut item.status, covered.status.into());
    item.own_status.get_or_insert(own);
    item.asked = covered.asked;
}

/// Which of these show another status than they keep.
pub(super) fn covered(turns: &Turns, items: &[Arc<Item>]) -> Vec<(usize, Covered)> {
    let now = turns.now(None);
    let covered: Vec<_> = items.iter().enumerate().filter_map(|(at, item)| Some((at, now.covers(item)?))).collect();
    if covered.is_empty() || !turns.followed() { Vec::new() } else { covered }
}

/// When a status was chosen: now, or in a change that waits for the main, made at that time.
pub(super) enum Chosen<'a> {
    Now(&'a Now<'a>, i64),
    Waits(i64),
}

/// Somebody chose this item's status: it's what shows, whatever the sessions on it are doing now.
pub(super) fn hold(item: &mut Item, chosen: &Chosen<'_>) {
    let mut links = std::mem::take(&mut item.sessions);
    for link in &mut links {
        let held = held(item, link, chosen);
        let Some(fields) = link.as_object_mut() else { continue };
        match held {
            Some(held) => { fields.insert(HELD.into(), held); }
            None => { fields.remove(HELD); }
        }
    }
    item.sessions = links;
}

fn held(item: &Item, link: &Value, chosen: &Chosen<'_>) -> Option<Value> {
    if !on_it(item, link) { return None; }
    let doing = match chosen {
        Chosen::Now(now, _) => now.of(link["session"].as_str()?),
        Chosen::Waits(at) => Some(Doing { works: true, asks: Some(*at) }),
    };
    match item.status.as_str() {
        // (One that's known to do nothing now takes it up again with its next turn anyway.)
        "todo" | "backlog" | "waiting" => (doing != Some(Doing::default())).then_some(match chosen {
            Chosen::Now(_, at) | Chosen::Waits(at) => Value::from(*at),
        }),
        "in-progress" => doing?.asks.map(Value::from),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WORKS: Doing = Doing { works: true, asks: None };

    fn now(doing: &[(&'static str, Doing)]) -> Now<'static> {
        let doing = doing.to_vec();
        Now(Box::new(move |session| doing.iter().find(|(id, _)| *id == session).map(|(_, doing)| *doing)))
    }

    fn item(status: &str, links: Value) -> Item {
        let stamp = json!({"at":1,"by":{"user":true}});
        Item::read("usr_you", &json!({"id":format!("wqi_{}", "t".repeat(20)),"title":"Work","status":status,
            "created":stamp,"updated":stamp,"sessions":links})).unwrap()
    }

    fn shows(item: &Item, now: &Now<'_>) -> String {
        now.covers(item).map_or(item.status.clone(), |covered| covered.status.into())
    }

    #[test]
    fn who_is_on_it_shows_it_at_work_and_a_word_on_it_stays() {
        let asks = |at| Doing { works: false, asks: Some(at) };
        let on = json!([{"session":"ses_one","since":1,"onIt":true},{"session":"ses_two","since":1,"onIt":true}]);
        for (one, two, wanted) in [
            (Some(WORKS), None, "in-progress"), (Some(WORKS), Some(asks(5)), "needs-you"),
            (Some(Doing::default()), Some(asks(5)), "needs-you"), (Some(Doing::default()), None, ""), (None, None, ""),
        ] {
            let doing: Vec<_> = [("ses_one", one), ("ses_two", two)].into_iter().filter_map(|(id, doing)| Some((id, doing?))).collect();
            let now = now(&doing);
            for status in ["todo", "backlog", "waiting"] {
                assert_eq!(shows(&item(status, on.clone()), &now), if wanted.is_empty() { status } else { wanted });
            }
            let working = if wanted == "needs-you" { wanted } else { "in-progress" };
            assert_eq!(shows(&item("in-progress", on.clone()), &now), working);
            for status in ["needs-you", "in-review", "done", "canceled"] {
                assert_eq!(shows(&item(status, on.clone()), &now), status);
            }
        }
        assert_eq!(shows(&item("todo", json!([{"session":"ses_one","since":1,"onIt":false}])), &now(&[("ses_one", WORKS)])), "todo");
    }

    #[test]
    fn a_status_chosen_during_a_turn_shows_until_the_next_one() {
        let on = json!([{"session":"ses_one","since":1,"onIt":true},{"session":"ses_two","since":1,"onIt":true}]);
        let both = now(&[("ses_one", WORKS), ("ses_two", WORKS)]);
        let mut chosen = item("waiting", on.clone());
        hold(&mut chosen, &Chosen::Now(&both, 7));
        assert_eq!(chosen.sessions.iter().map(|link| link[HELD].clone()).collect::<Vec<_>>(), [json!(7), json!(7)]);
        assert_eq!(shows(&chosen, &both), "waiting");
        chosen.sessions[0].as_object_mut().unwrap().remove(HELD);
        assert_eq!(shows(&chosen, &both), "in-progress", "its next turn");
        // One nothing is known of may be at work: it says so itself with its next turn.
        for (doing, held) in [(vec![("ses_one", Doing::default())], vec![Value::Null, json!(7)]), (vec![], vec![json!(7), json!(7)])] {
            let mut chosen = item("todo", on.clone());
            hold(&mut chosen, &Chosen::Now(&now(&doing), 7));
            assert_eq!(chosen.sessions.iter().map(|link| link[HELD].clone()).collect::<Vec<_>>(), held);
        }
    }

    #[test]
    fn a_question_that_was_moved_on_from_waits_no_more_and_a_new_one_does() {
        let on = json!([{"session":"ses_one","since":1,"onIt":true}]);
        let asks = |at| now(&[("ses_one", Doing { works: true, asks: Some(at) })]);
        let mut moved = item("in-progress", on);
        assert_eq!(shows(&moved, &asks(5)), "needs-you");
        hold(&mut moved, &Chosen::Now(&asks(5), 7));
        assert_eq!(shows(&moved, &asks(5)), "in-progress");
        assert_eq!(shows(&moved, &asks(6)), "needs-you");
    }
}
