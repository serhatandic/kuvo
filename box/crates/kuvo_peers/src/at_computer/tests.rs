use super::*;
use std::sync::atomic::{AtomicI64, Ordering};

const NOW: Millis = 1_800_000_000_000;
const MINUTE: Millis = 60_000;
const HOUR: Millis = 60 * MINUTE;
const ISTANBUL: i32 = 3 * 3600;

fn said(word: Word) -> Option<Said> {
    Some(Said { word, offset: Some(ISTANBUL) })
}
fn away(ago: Millis) -> Option<Said> {
    said(Word::Away { since: NOW - ago, left: false })
}
fn there(word: Option<Said>) -> Other {
    Other { said: word, link: Link::Connected { fresh: true } }
}
fn lost(word: Option<Said>, ago: Millis) -> Other {
    Other { said: word, link: Link::Lost { at: NOW - ago } }
}
fn since(ago: Millis) -> Presence {
    Presence::Away { since: NOW - ago, offset: ISTANBUL }
}
fn answer(own: Option<Said>, others: &[Other]) -> Presence {
    combine(own, others.iter().copied(), NOW).0
}

#[test]
fn two_computers_at_once_one_in_use_is_enough() {
    assert_eq!(answer(said(Word::Here), &[there(away(HOUR))]), Presence::Here);
    assert_eq!(answer(away(HOUR), &[there(said(Word::Here))]), Presence::Here);
    // The last one left says since when.
    assert_eq!(answer(away(HOUR), &[there(away(20 * MINUTE))]), since(20 * MINUTE));
}

#[test]
fn one_lost_while_the_person_was_there_is_not_known_never_away() {
    assert_eq!(answer(away(HOUR), &[lost(said(Word::Here), 10 * MINUTE)]), Presence::Unknown);
    // Asleep, it said away first.
    assert_eq!(answer(away(HOUR), &[lost(away(10 * MINUTE), 10 * MINUTE)]), since(10 * MINUTE));
    // Another was used and left after that: that's the latest word.
    assert_eq!(answer(away(5 * MINUTE), &[lost(said(Word::Here), 10 * MINUTE)]), since(5 * MINUTE));
}

#[test]
fn one_that_hasnt_connected_for_days_doesnt_keep_it_unknown() {
    let days = 3 * 24 * HOUR;
    for old in [said(Word::Here), said(Word::Unknown), None] {
        let own = away(2 * HOUR);
        assert_eq!(answer(own, &[lost(old, days)]), since(2 * HOUR), "{old:?}");
    }
    // It was the last one used: they've been away since then at least.
    assert_eq!(answer(away(days + HOUR), &[lost(said(Word::Here), days)]), since(days));
    let (presence, changes) = combine(away(2 * HOUR), [lost(said(Word::Here), HOUR)], NOW);
    assert_eq!((presence, changes), (Presence::Unknown, Some(NOW - HOUR + LOST_FOR)), "and it's looked at again then");
}

#[test]
fn since_is_by_the_persons_clock_whichever_computer_it_comes_from() {
    let days = 3 * 24 * HOUR;
    let passed_on = |word| unwire(&wire(said(word), NOW), NOW);
    // Lost while in use: when it was is by the clock it gave as it said "here".
    assert_eq!(answer(None, &[there(Some(Said { word: Word::Away { since: NOW - days - HOUR, left: false }, offset: None })), lost(passed_on(Word::Here), days)]), since(days));
    // One that never said, or gave no clock: by the clock of the one that did.
    assert_eq!(answer(away(days + HOUR), &[lost(None, days)]), since(days));
}

#[test]
fn an_app_closed_or_that_doesnt_say_is_not_known() {
    assert_eq!(answer(said(Word::Closed { since: NOW - MINUTE }), &[]), Presence::Unknown);
    assert_eq!(answer(away(HOUR), &[there(said(Word::Closed { since: NOW - MINUTE }))]), Presence::Unknown);
    // An older app, or an older computer, now.
    assert_eq!(answer(away(MINUTE), &[there(said(Word::Unknown))]), Presence::Unknown);
    assert_eq!(answer(away(MINUTE), &[there(None)]), Presence::Unknown);
    // One in use still is.
    assert_eq!(answer(said(Word::Here), &[there(None)]), Presence::Here);
}

#[test]
fn a_server_where_the_app_never_ran_doesnt_count() {
    assert_eq!(answer(None, &[there(away(HOUR))]), since(HOUR));
    assert_eq!(answer(away(HOUR), &[there(said(Word::NoApp))]), since(HOUR));
    assert_eq!(answer(None, &[there(said(Word::NoApp))]), Presence::Unknown);
}

#[test]
fn between_computers_only_the_state_and_how_long_go() {
    let there = Said { word: Word::Away { since: NOW - HOUR, left: true }, offset: Some(ISTANBUL) };
    let words = wire(Some(there), NOW);
    assert_eq!(words, json!({ "state": "away", "for": HOUR, "offset": ISTANBUL, "left": true }));
    // Its clock is a day ahead of this one's: the length is what's kept.
    assert_eq!(unwire(&words, NOW - 24 * HOUR).unwrap().word, Word::Away { since: NOW - 25 * HOUR, left: true });
    assert_eq!(wire(said(Word::Here), NOW), json!({ "state": "here", "offset": ISTANBUL }));
    assert_eq!(wire(None, NOW), json!({ "state": "none" }));
    assert_eq!(unwire(&json!({ "state": "asleep" }), NOW).unwrap().word, Word::Unknown);
    assert!(unwire(&json!("here"), NOW).is_none());
}

struct Here {
    at: AtComputer,
    clock: Arc<AtomicI64>,
    _run: tempfile::TempDir,
}

impl Here {
    fn new() -> Self {
        let run = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(NOW));
        Self { at: Self::opened(&run, &clock), clock, _run: run }
    }
    fn opened(run: &tempfile::TempDir, clock: &Arc<AtomicI64>) -> AtComputer {
        let clock = clock.clone();
        AtComputer::open(run.path().to_owned(), Arc::new(move || clock.load(Ordering::SeqCst)))
    }
    fn restart(&mut self) {
        self.at = Self::opened(&self._run, &self.clock);
    }
    fn pass(&self, time: Millis) {
        self.clock.fetch_add(time, Ordering::SeqCst);
    }
    fn now(&self) -> Millis {
        self.clock.load(Ordering::SeqCst)
    }
    /// What this computer says after its own rules ran, `open`: with an app's line here.
    fn looks(&self, open: bool, silent: &mut Option<Millis>) -> Presence {
        self.at.own_app(open, silent, self.now(), &mut Due::default());
        combine(self.at.state().own(), [], self.now()).0
    }
}

#[test]
fn an_app_counts_only_while_it_follows() {
    let here = Here::new();
    let quiet = &mut None;
    assert_eq!(here.at.say("app", said(Word::Here).unwrap()), None, "it isn't following");
    let app = here.at.follow_app("app".into());
    here.at.say("app", said(Word::Here).unwrap()).unwrap();
    assert_eq!(here.looks(true, quiet), Presence::Here);
    // Opened again before the first one's line is let go: the newest one's word counts.
    let again = here.at.follow_app("again".into());
    assert_eq!(here.at.say("app", away(0).unwrap()), None);
    here.at.say("again", said(Word::Here).unwrap()).unwrap();
    drop(app);
    assert_eq!(here.looks(true, quiet), Presence::Here);
    // Closed while the person still uses the computer.
    drop(again);
    assert_eq!(here.looks(false, quiet), Presence::Unknown);
}

#[test]
fn away_as_the_session_ends_stands_with_the_app_closed_and_away_before_a_crash_doesnt() {
    for (left, then) in [(true, since(HOUR)), (false, Presence::Unknown)] {
        let here = Here::new();
        let app = here.at.follow_app("app".into());
        here.at.say("app", said(Word::Away { since: NOW - HOUR, left }).unwrap()).unwrap();
        assert_eq!(here.looks(true, &mut None), since(HOUR));
        drop(app);
        assert_eq!(here.looks(false, &mut None), then);
    }
}

#[test]
fn a_restart_keeps_away_until_the_app_is_back_and_never_here() {
    let mut here = Here::new();
    let quiet = &mut None;
    let app = here.at.follow_app("app".into());
    here.at.say("app", away(HOUR).unwrap()).unwrap();
    std::mem::forget(app);
    here.restart();
    here.pass(MINUTE);
    assert_eq!(here.looks(false, quiet), since(HOUR));
    here.pass(2 * MINUTE);
    assert_eq!(here.looks(false, quiet), Presence::Unknown, "the app never came back");

    let app = here.at.follow_app("app".into());
    here.at.say("app", said(Word::Here).unwrap()).unwrap();
    std::mem::forget(app);
    here.restart();
    assert_eq!(here.looks(false, quiet), Presence::Unknown);
    let _app = here.at.follow_app("app".into());
    here.at.say("app", said(Word::Here).unwrap()).unwrap();
    assert_eq!(here.looks(true, quiet), Presence::Here);
}

#[test]
fn an_older_app_that_never_says_is_not_known_while_its_open() {
    let here = Here::new();
    let quiet = &mut None;
    assert_eq!(here.looks(false, quiet), Presence::Unknown);
    assert_eq!(here.at.state().own(), None, "no app ever ran here");
    here.looks(true, quiet);
    assert_eq!(here.at.state().own(), None, "a newer one follows a moment after it connects");
    here.pass(MINUTE);
    here.looks(true, quiet);
    assert_eq!(here.at.state().own().unwrap().word, Word::Unknown);
    here.looks(false, quiet);
    assert_eq!(here.at.state().own().unwrap().word, Word::Closed { since: here.now() });
}

#[test]
fn a_connection_that_drops_for_a_moment_changes_nothing() {
    let mut peer = Peer { fresh: true, ..Peer::default() };
    let stands = |peer: &Peer, now| peer.stands(now, &mut Due::default());
    let connected = Some(Link::Connected { fresh: true });
    assert_eq!(stands(&peer, NOW), connected);
    peer.lost = Some(NOW);
    assert_eq!(stands(&peer, NOW + 30_000), connected);
    assert_eq!(stands(&peer, NOW + GRACE), Some(Link::Lost { at: NOW }));
    // Back: what it said stands for a moment, until it says it again.
    peer.again(NOW);
    peer.lost = None;
    assert_eq!(stands(&peer, NOW + 40_000), connected);
    assert_eq!(stands(&peer, NOW + GRACE), Some(Link::Connected { fresh: false }));
    assert_eq!(stands(&Peer { lost: Some(0), ..Peer::default() }, NOW), None, "never heard from");
}

#[test]
fn the_same_absence_said_again_isnt_written_again() {
    let here = Here::new();
    let mut links = Links::default();
    here.at.take(&mut links, "peer".into(), &json!({ "state": "away", "for": HOUR }), NOW);
    let kept = here.at.state().kept.clone();
    here.at.take(&mut links, "peer".into(), &json!({ "state": "away", "for": HOUR + 10 * MINUTE + 40, "ask": true }), NOW + 10 * MINUTE);
    assert_eq!(here.at.state().kept, kept);
    assert!(links.0["peer"].answer && links.0["peer"].fresh);
    here.at.take(&mut links, "peer".into(), &json!({ "state": "here" }), NOW);
    assert_ne!(here.at.state().kept, kept);
}
