//! Whether this computer's copy of the Marketplace list is known to be the main computer's.
//!
//! The main sends every change to the computers connected to it as it makes it. So once the main
//! has confirmed this computer's copy, the copy stays right for as long as the two stay
//! connected. It's unknown again after a start, a wake, or once the main can't be reached; then
//! this computer asks the main by itself, before anyone opens the page, and again every few
//! seconds until it answers. The page says "not added" only from a confirmed list.

use std::{sync::Arc, time::{Duration, Instant}};

use serde_json::{Value, json};

use super::{MarketplaceService, PeerAct, no};

/// How long one check waits for the main computer.
const CHECK_WAIT: Duration = Duration::from_secs(5);
/// How often an unconfirmed list is checked again, and a confirmed one's main looked at.
const CHECK_EVERY: Duration = Duration::from_secs(5);
/// After a start or a wake, how long a main not heard of yet is still being looked for.
const LOOK_FOR_MAIN: Duration = Duration::from_secs(10);
/// How long a page read waits for a check under way, so the ordinary case doesn't flash.
const SETTLE: Duration = Duration::from_secs(1);

const SKILL_WAIT: &str = "Getting the latest skills before this computer becomes the main computer. If they don't arrive within 2 minutes, it goes ahead with the skills it has.";

/// The list as the page may show it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ListState {
    /// The main's list: this computer is the main, has no setup, or the main confirmed it.
    Confirmed,
    /// Being checked with the main computer (by its name).
    Checking(String),
    WaitingForSkills,
    /// The main computer (by its name) didn't answer, or can't be reached.
    Unanswered(String),
}

impl ListState {
    pub(crate) fn confirmed(&self) -> bool { matches!(self, ListState::Confirmed) }

    /// Its name on the page's answer (`listState`).
    pub(in crate::marketplace) fn id(&self) -> &'static str {
        match self {
            ListState::Confirmed => "confirmed",
            ListState::Checking(_) | ListState::WaitingForSkills => "checking",
            ListState::Unanswered(_) => "unanswered",
        }
    }

    /// How soon the app reads the page again (ms): while checking, soon; while unanswered, a
    /// little later, so it clears by itself once the main answers.
    pub(in crate::marketplace) fn read_again_in(&self) -> Option<u64> {
        match self {
            ListState::Confirmed => None,
            ListState::Checking(_) | ListState::WaitingForSkills => Some(1000),
            ListState::Unanswered(_) => Some(5000),
        }
    }

    /// An area's line under its title, in place of its usual one; none where confirmed.
    pub(in crate::marketplace) fn line(&self, what: &str) -> Option<String> {
        match self {
            ListState::Confirmed => None,
            ListState::WaitingForSkills => Some(SKILL_WAIT.into()),
            ListState::Checking(main) => Some(format!("Checking with {main} for {what} added on your other computers…")),
            ListState::Unanswered(main) => Some(format!("{main} isn’t answering, so {what} added on your other computers may be missing here. You can add one once it answers.")),
        }
    }

    /// The page's one line on it, under its title.
    pub(in crate::marketplace) fn late(&self) -> Option<String> {
        match self {
            ListState::Confirmed => None,
            ListState::WaitingForSkills => Some("Getting the latest skills from your other computer…".into()),
            ListState::Checking(main) => Some(format!("Checking with {main}…")),
            ListState::Unanswered(main) => Some(format!("{main} isn’t answering. Something added elsewhere may be missing here.")),
        }
    }

    /// An item not in this computer's list, on its own sheet: what's known of it.
    pub(in crate::marketplace) fn not_known(&self) -> Option<Value> {
        let words = match self {
            ListState::Confirmed => return None,
            ListState::WaitingForSkills => SKILL_WAIT.to_owned(),
            ListState::Checking(main) => format!("Checking with {main} whether it’s added…"),
            ListState::Unanswered(main) => format!("{main} isn’t answering, so this can’t be added yet. It may already be added on your other computers."),
        };
        Some(json!({"words": words, "tone": "quiet"}))
    }
}

/// What's known of the check with the main computer.
pub(in crate::marketplace) struct ListCheck {
    state: std::sync::Mutex<Check>,
    /// A page read wants a check now (Try Again, or the page opened on an unconfirmed list).
    wanted: tokio::sync::Notify,
}

struct Check {
    /// The main computer that confirmed this computer's copy since it last started, woke or
    /// lost the main.
    confirmed: Option<String>,
    checking: bool,
    /// The last check went unanswered (late, refused, or the main away).
    unanswered: bool,
    /// When this computer started or last woke.
    since: Instant,
}

impl Default for ListCheck {
    fn default() -> Self {
        Self {
            state: std::sync::Mutex::new(Check { confirmed: None, checking: false, unanswered: false, since: Instant::now() }),
            wanted: tokio::sync::Notify::new(),
        }
    }
}

impl ListCheck {
    fn with<T>(&self, f: impl FnOnce(&mut Check) -> T) -> T {
        f(&mut self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// The main computer (by its key) just sent its signed list, as after a change made here.
    pub(in crate::marketplace) fn confirmed_by(&self, main: &str) {
        self.with(|c| { c.confirmed = Some(main.to_owned()); c.unanswered = false; });
    }

    /// This computer woke: what it had confirmed may have changed meanwhile.
    fn woke(&self) {
        self.with(|c| { c.confirmed = None; c.unanswered = false; c.since = Instant::now(); });
    }
}

impl MarketplaceService {
    /// The list as the page may show it now.
    pub(crate) fn list_state(&self) -> ListState {
        let Some(setup) = self.installations.setup_state().filter(|s| !s.main_here) else { return ListState::Confirmed };
        if setup.waiting_for_skills {
            self.list.with(|c| c.confirmed = None);
            return ListState::WaitingForSkills;
        }
        let main = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == setup.primary);
        let name = main.as_ref().map_or_else(|| "The main computer".to_owned(), |c| c.name.clone());
        let available = main.as_ref().is_some_and(|c| c.available);
        // (An older main can't be asked: its changes arrive as it makes them, as before.)
        if available && main.as_ref().is_some_and(|c| !c.supports_app_snapshot) { return ListState::Confirmed; }
        self.list.with(|c| {
            if setup.behind || !available { c.confirmed = None; }
            if c.confirmed.as_deref() == Some(setup.primary.as_str()) {
                ListState::Confirmed
            } else if main.as_ref().is_some_and(|c| c.standby) {
                ListState::Checking(name)
            } else if c.unanswered || (!available && c.since.elapsed() >= LOOK_FOR_MAIN) {
                ListState::Unanswered(name)
            } else {
                ListState::Checking(name)
            }
        })
    }

    /// The list as a page read shows it: a check under way is waited for briefly, and one that
    /// isn't confirmed is checked again now.
    pub(in crate::marketplace) async fn settled_list_state(&self) -> ListState {
        let state = self.list_state();
        if state.confirmed() { return state; }
        self.list.wanted.notify_one();
        let until = Instant::now() + SETTLE;
        let mut state = state;
        while matches!(state, ListState::Checking(_)) && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(50)).await;
            state = self.list_state();
        }
        state
    }

    /// Asks the main computer for a newer signed list and takes it; its answer confirms this
    /// computer's copy. Only a signed list from the main changes the copy: an answer that's
    /// late, refused or unsigned changes nothing. Nothing to ask where this computer is the main,
    /// has no setup, or the main is away or too old to answer.
    pub(in crate::marketplace) async fn ask_main(&self, wait: Duration) -> Result<(), (u16, Value)> {
        let Some(setup) = self.installations.setup_state().filter(|s| !s.main_here) else { return Ok(()) };
        let Some(main) = self.peers.computers(&self.computer_name).into_iter()
            .find(|c| c.key == setup.primary && c.available && c.supports_app_snapshot)
        else { return Ok(()) };
        let (status, value) = tokio::time::timeout(wait, self.peers.forward(&main.key, PeerAct {
            method: "GET".into(), item: "installation-snapshot".into(),
            body: json!({"sequence": setup.sequence, "largeSkills": true,
                "skillFiles": kuvo_setup::marketplace_data::blobs::known(setup.value.as_ref())}),
        })).await.map_err(|_| no(503, "The main computer didn’t answer. Try Marketplace again in a moment."))?;
        if status != 200 { return Err((status, value)); }
        if !value.is_null() {
            self.accept_files(&main.key, value).await?;
            self.connections.project_apps(None).await;
            self.connections.clean_removed_connections().await;
        }
        // (The main may have changed meanwhile: it confirmed only its own list.)
        if self.installations.setup_state().is_some_and(|now| now.primary == main.key) {
            self.list.confirmed_by(&main.key);
        }
        Ok(())
    }

    /// One check with the main, where the list isn't confirmed and the main can be reached.
    async fn check_list(&self) {
        let Some(setup) = self.installations.setup_state().filter(|s| !s.main_here) else { return };
        let main = self.peers.computers(&self.computer_name).into_iter().find(|c| c.key == setup.primary);
        if !main.as_ref().is_some_and(|c| c.available) {
            self.list.with(|c| c.confirmed = None);
            return;
        }
        let start = self.list.with(|c| {
            let start = (setup.behind || c.confirmed.as_deref() != Some(setup.primary.as_str())) && !c.checking;
            if start { c.checking = true; }
            start
        });
        if !start { return; }
        let answered = self.ask_main(CHECK_WAIT).await.is_ok();
        self.list.with(|c| { c.checking = false; c.unanswered = !answered; });
        // (A main back from an update can now keep what an older version of it couldn't.)
        if answered { self.return_kept_skills().await; }
    }

    /// Keeps the list confirmed by itself: checks it after a start, a wake or a lost main, and
    /// again every few seconds until the main answers. Runs for as long as the box does.
    pub async fn keep_list_confirmed(self: Arc<Self>) {
        let mut resumes = kuvo_os::power::watch_resumes();
        let mut computers = self.peers.changes();
        loop {
            self.check_list().await;
            tokio::select! {
                woke = resumes.changed() => match woke {
                    Ok(()) => self.list.woke(),
                    Err(_) => std::future::pending::<()>().await,
                },
                () = computers.changed() => {}
                () = self.list.wanted.notified() => {}
                () = tokio::time::sleep(CHECK_EVERY) => {}
            }
        }
    }
}
