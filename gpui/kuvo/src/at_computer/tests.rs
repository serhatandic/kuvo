use std::cell::Cell;

use super::*;

const MINUTE: i64 = 60_000;
const START: i64 = 1_800_000_000_000;
const AFTER: Duration = Duration::from_secs(300);

/// A computer whose clock and last input the test sets.
struct Computer {
    now: Cell<i64>,
    used: Cell<Option<i64>>,
    locked: Cell<bool>,
    tells: bool,
    looks: Cell<usize>,
}

impl System for Computer {
    fn idle(&self) -> Option<Duration> {
        self.looks.set(self.looks.get() + 1);
        self.used.get().map(|used| Duration::from_millis((self.now.get() - used) as u64))
    }
    fn locked(&self) -> bool {
        self.locked.get()
    }
    fn tells_when_used(&self) -> bool {
        self.tells
    }
}

struct Run {
    computer: Computer,
    watch: Watch,
    /// When it looks by itself next.
    due: Option<i64>,
    said: Vec<(i64, Stands)>,
}

impl Run {
    fn new(tells: bool) -> Run {
        let computer = Computer { now: Cell::new(START), used: Cell::new(Some(START)), locked: Cell::new(false), tells, looks: Cell::new(0) };
        let mut run = Run { computer, watch: Watch::default(), due: None, said: Vec::new() };
        run.hear(Event::Asked(AFTER));
        run
    }

    fn look(&mut self) {
        let now = self.computer.now.get();
        let (say, again) = self.watch.look(&self.computer, now);
        self.due = again.map(|again| now + again.as_millis() as i64);
        self.said.extend(say.map(|stands| ((now - START) / 1000, stands)));
    }

    fn hear(&mut self, event: Event) {
        self.watch.hear(&event, self.computer.now.get());
        self.look();
    }

    /// Lets `time` ms go by, used every `every` ms where given.
    fn pass(&mut self, time: i64, every: Option<i64>) {
        let end = self.computer.now.get() + time;
        let mut input = every.map(|every| self.computer.now.get() + every);
        loop {
            let next = [self.due, input].into_iter().flatten().filter(|at| *at <= end).min();
            let Some(at) = next else { break };
            self.computer.now.set(at);
            if input == Some(at) {
                self.computer.used.set(Some(at));
                input = every.map(|every| at + every);
                if self.computer.tells && matches!(self.watch.said, Some(Stands::Away { .. })) {
                    self.hear(Event::Used);
                }
            }
            if self.due == Some(at) {
                self.look();
            }
        }
        self.computer.now.set(end);
    }

    fn leaving(ends: bool) -> Event {
        Event::Leaving { ends, done: channel().0 }
    }

    fn states(&self) -> Vec<Stands> {
        self.said.iter().map(|(_, stands)| *stands).collect()
    }
}

fn away(minutes: i64) -> Stands {
    Stands::Away { since: START + minutes * MINUTE, leaves: false }
}

#[test]
fn nothing_is_said_while_nothing_changes() {
    let mut run = Run::new(false);
    run.pass(60 * MINUTE, Some(MINUTE));
    assert_eq!(run.states(), [Stands::Here], "an hour of use is one word");
    assert!(run.computer.looks.get() <= 20, "looked at once each time five minutes would be over: {}", run.computer.looks.get());
    run.computer.used.set(Some(run.computer.now.get()));
    run.pass(60 * MINUTE, None);
    assert_eq!(run.states(), [Stands::Here, away(60)], "an hour away is one more");
}

#[test]
fn a_computer_left_unlocked_is_away_after_five_minutes_and_back_at_the_next_input() {
    for tells in [false, true] {
        let mut run = Run::new(tells);
        run.pass(30 * MINUTE, None);
        assert_eq!(run.said, [(0, Stands::Here), (300, away(0))]);
        let looks = run.computer.looks.get();
        run.pass(30 * MINUTE, None);
        let looks = run.computer.looks.get() - looks;
        assert_eq!(looks, if tells { 0 } else { 180 }, "every ten seconds only where nothing says it's used");
        run.computer.used.set(Some(run.computer.now.get()));
        if tells {
            run.hear(Event::Used);
        }
        run.pass(10_000, None);
        assert_eq!(run.states(), [Stands::Here, away(0), Stands::Here]);
    }
}

#[test]
fn sleep_says_away_first_and_waking_locked_says_nothing_more() {
    let mut run = Run::new(false);
    run.pass(3 * MINUTE, Some(MINUTE));
    run.hear(Run::leaving(false));
    assert_eq!(run.states(), [Stands::Here, away(3)]);
    assert_eq!(run.due, None, "a sleeping computer isn't looked at");
    // It wakes for a moment by itself: nobody is there.
    run.look();
    run.computer.locked.set(true);
    run.pass(8 * 60 * MINUTE, None);
    run.computer.used.set(Some(run.computer.now.get()));
    run.hear(Event::Woke);
    assert_eq!(run.said.len(), 2, "typing the password isn't being back yet");
    run.computer.locked.set(false);
    run.hear(Event::Locked(false));
    assert_eq!(run.states()[2..], [Stands::Here]);
}

#[test]
fn a_locked_computer_is_away_at_once() {
    let mut run = Run::new(false);
    run.pass(2 * MINUTE, Some(MINUTE));
    run.computer.locked.set(true);
    run.hear(Event::Locked(true));
    assert_eq!(run.states(), [Stands::Here, away(2)]);
    assert_eq!(run.due, None);
}

#[test]
fn logging_out_stands_after_the_app_and_one_called_off_doesnt() {
    let mut run = Run::new(false);
    run.pass(30 * MINUTE, None);
    // (Away already: that the computer itself goes is news.)
    run.hear(Run::leaving(true));
    let leaves = Stands::Away { since: START, leaves: true };
    assert_eq!(run.states(), [Stands::Here, away(0), leaves]);
    run.computer.used.set(Some(run.computer.now.get()));
    run.pass(2 * MINUTE, Some(MINUTE / 2));
    assert_eq!(run.states()[3..], [Stands::Here], "still there a minute later");
}

#[test]
fn a_system_that_doesnt_tell_isnt_taken_for_away() {
    let mut run = Run::new(false);
    run.computer.used.set(None);
    run.hear(Event::Asked(AFTER));
    run.pass(60 * MINUTE, None);
    assert_eq!(run.states(), [Stands::Here, Stands::Unknown]);
    assert_eq!(run.due, None);
}

#[test]
fn its_kuvo_hears_how_it_stands_each_time_it_asks_and_never_before() {
    let mut run = Run::new(false);
    run.watch = Watch::default();
    run.said.clear();
    run.hear(Event::Used);
    assert_eq!((run.said.len(), run.due), (0, None), "one from before this never asks");
    run.hear(Event::Asked(AFTER));
    run.hear(Event::Asked(AFTER));
    assert_eq!(run.states(), [Stands::Here, Stands::Here]);
}
