//! Whether you're at this computer: when it was last used and whether it's locked, as the system
//! has it. Never which app you use or what for. This computer's Kuvo is told only when it changes
//! (`kuvo_box::at_computer`); how long unused is away is its rule, not this app's.
//!
//! While you're here it's looked at once, when that time would be over. While you're away and the
//! screen isn't locked, the system says when it's used again; one that can't is looked at every ten
//! seconds.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kuvo_box::BoxClient;
use kuvo_box::at_computer::{Following, Stands};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(windows)]
mod windows;

/// How often an unused, unlocked computer is looked at where its system doesn't say it's used.
const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// After this computer's Kuvo didn't take what was said.
const SAY_AGAIN: Duration = Duration::from_secs(30);
/// A log out or shutdown still not over by then was called off.
const LEAVING: i64 = 60_000;
/// The most a computer going to sleep waits here: its Kuvo answers within two seconds.
const GOES_WITHIN: Duration = Duration::from_secs(2);

/// What the system knows.
pub trait System: Send {
    /// Since its last input; none where it doesn't say.
    fn idle(&self) -> Option<Duration>;
    /// Whether it's locked, or shows someone else's session.
    fn locked(&self) -> bool;
    /// Whether it says [`Event::Used`] at the next input (asked while it's unused).
    fn tells_when_used(&self) -> bool {
        false
    }
}

/// What happens to it.
pub enum Event {
    /// Its Kuvo wants to know, with how long unused is away.
    Asked(Duration),
    Locked(bool),
    Used,
    /// It goes to sleep, or (`ends`) your session ends. `done` goes once that's said.
    Leaving { ends: bool, done: Sender<()> },
    Woke,
    Display(bool),
}

/// What's been said, and what's known besides the system's own answers.
#[derive(Default)]
pub struct Watch {
    after: Option<Duration>,
    said: Option<Stands>,
    locked: Option<bool>,
    asleep: bool,
    display_asleep: bool,
    /// When a log out or shutdown under way counts as called off.
    ends: Option<i64>,
}

impl Watch {
    pub fn hear(&mut self, event: &Event, now: i64) {
        match event {
            Event::Asked(after) => {
                (self.after, self.said, self.locked) = (Some(*after), None, None);
            }
            Event::Locked(locked) => self.locked = Some(*locked),
            Event::Display(on) => self.display_asleep = !on,
            Event::Used => {}
            Event::Leaving { ends: false, .. } => self.asleep = true,
            Event::Leaving { ends: true, .. } => self.ends = Some(now + LEAVING),
            Event::Woke => (self.asleep, self.locked) = (false, None),
        }
    }

    /// What to say now, if it isn't what was said last, and when to look again with nothing heard.
    pub fn look(&mut self, system: &dyn System, now: i64) -> (Option<Stands>, Option<Duration>) {
        let Some(after) = self.after else { return (None, None) };
        self.ends = self.ends.filter(|ends| now < *ends);
        let locked = *self.locked.get_or_insert_with(|| system.locked());
        let idle = system.idle();
        let since = now - idle.map_or(0, |idle| idle.as_millis() as i64);
        let (stands, again) = match idle {
            _ if locked || self.asleep || self.ends.is_some() => {
                (Stands::Away { since, leaves: self.ends.is_some() }, self.ends.map(|ends| Duration::from_millis((ends - now) as u64)))
            }
            None => (Stands::Unknown, None),
            Some(idle) if idle < after => (Stands::Here, Some(after - idle)),
            Some(_) => (Stands::Away { since, leaves: false }, (!system.tells_when_used()).then_some(LOOK_AGAIN)),
        };
        let same = match (self.said, stands) {
            // (The same absence, whenever it's looked at.)
            (Some(Stands::Away { leaves: before, .. }), Stands::Away { leaves, .. }) => before == leaves,
            (said, _) => said == Some(stands),
        };
        if same {
            return (None, again);
        }
        self.said = Some(stands);
        (Some(stands), again)
    }

    /// What was said last didn't arrive.
    pub fn unsaid(&mut self) {
        self.said = None;
    }
}

/// Tells this computer's Kuvo from now on, for as long as the app runs (once: a window made again
/// changes nothing).
pub fn start(nearest: BoxClient, cx: &mut gpui::App) {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let (send, receive) = async_channel::unbounded();
        follow(nearest, send);
        cx.spawn(async move |cx| {
            while let Ok(visible) = receive.recv().await {
                cx.update(|cx| cx.set_global(Screen { visible }));
            }
        }).detach();
    });
}

/// Idle time alone never hides a window.
pub(crate) struct Screen {
    pub visible: bool,
}

impl gpui::Global for Screen {}

fn follow(nearest: BoxClient, screen: async_channel::Sender<bool>) {
    let (tell, heard) = channel();
    let told = tell.clone();
    // (macOS says these on the main thread. A Linux desktop may answer late: not on it.)
    #[cfg(target_os = "macos")]
    let system = mac::Mac::follow(told);
    let app = format!("app-{}-{}", std::process::id(), now());
    let follows = nearest.follow_at_computer(&app, move |after| {
        let _ = tell.send(Event::Asked(after));
    });
    let _ = std::thread::Builder::new().name("kuvo at computer".into()).spawn(move || {
        #[cfg(windows)]
        let system = windows::Windows::follow(told);
        #[cfg(target_os = "linux")]
        let system = linux::Linux::follow(told);
        run(&system, &heard, &nearest, &app, follows, screen);
    });
}

fn run(system: &dyn System, heard: &Receiver<Event>, nearest: &BoxClient, app: &str, _follows: Following, screen: async_channel::Sender<bool>) {
    let mut visible = true;
    let mut watch = Watch::default();
    let mut again: Option<Duration> = None;
    loop {
        let event = match again {
            Some(wait) => heard.recv_timeout(wait),
            None => heard.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        match &event {
            Ok(event) => watch.hear(event, now()),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        let now = now();
        let (say, next) = watch.look(system, now);
        let showing = !watch.asleep && !watch.display_asleep && !watch.locked.unwrap_or_else(|| system.locked());
        if showing != visible {
            visible = showing;
            let _ = screen.try_send(visible);
        }
        again = next;
        if let Some(stands) = say
            && nearest.say_at_computer(app, stands, crate::pasted::utc_offset(now / 1000)).is_err()
        {
            // (Its line gone, it asks once it's back.)
            watch.unsaid();
            again = Some(next.map_or(SAY_AGAIN, |next| next.min(SAY_AGAIN)));
        }
    }
}

pub(crate) fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |since| since.as_millis() as i64)
}

/// Says that the computer goes to sleep or your session ends, and waits until that's passed on:
/// called where the system waits for it.
fn leaving(tell: &Sender<Event>, ends: bool) {
    let (done, told) = channel();
    if tell.send(Event::Leaving { ends, done }).is_ok() {
        let _ = told.recv_timeout(GOES_WITHIN);
    }
}

#[cfg(test)]
mod tests;
