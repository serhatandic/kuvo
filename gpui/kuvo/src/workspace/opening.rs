//! The app's first minutes in the window: what's over it until the app has closed around Chief
//! ([`Opening`]), what he asks first in his chat ([`FirstJobs`]), and what was asked for on the way
//! there and still goes on.

use kuvo_box::bots::{FreeModel, FreeState};
use kuvo_box::client::Draft;
use kuvo_ui::{Button, ButtonSize, IconSize, Standing, row::NavRow, small::{spinner, status_dot}};

use super::*;
use crate::first_jobs::{self, FirstJobs};
use crate::launch::{HERE, HERE_IN_WORDS};
use crate::opening::{self, Here, Opening, Told};
use crate::plan_list::sign_ins::{self, SignIns};
use crate::moves::SignInFirst;
use crate::plan_list::PlansAsked;
use crate::settings::OnComputer;

/// How long Chief's chat is waited for at most, once the way on was pressed.
const WAITS: Duration = Duration::from_secs(10);
/// How long he looks at what he was just asked.
const LOOKS: Duration = Duration::from_millis(1100);
/// When the plans open after a job nobody can do yet: its words are in their place by then.
const THEN_PLANS: Duration = Duration::from_millis(700);

/// The opening over the window.
pub(super) struct Over {
    view: Entity<Opening>,
    /// Its way on was pressed: the app takes its place once Chief's chat is there, or by then.
    leaves: Option<Task<()>>,
    _asks: Subscription,
    _reads: Option<Subscription>,
}

impl Workspace {
    /// Does `act` once what's being done is, with the window at hand.
    fn in_window(&self, cx: &mut Context<Self>, act: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) + 'static) {
        let (this, handle) = (cx.entity().downgrade(), self.window_handle);
        App::defer(cx, move |cx| {
            handle.update(cx, |_, window, cx| this.update(cx, |this, cx| act(this, window, cx))).ok();
        });
    }

    /// What's over the window until the app is there, or its plans over the app.
    pub fn opening(&self) -> Option<&Entity<Opening>> {
        self.opening.as_ref().map(|over| &over.view)
    }

    /// Whether nothing of the app can be seen for it.
    pub(super) fn is_covered(&self, cx: &App) -> bool {
        self.opening().is_some_and(|opening| !opening.read(cx).shows_app())
    }

    /// Whether nothing under the opening is followed yet. Once its way on was pressed, all of it is,
    /// as if it were on screen: the app closes around what's read by then. (The plans over the app
    /// leave it going: it's drawn behind them, and there again as it was.)
    pub(super) fn holds_app_back(&self, cx: &App) -> bool {
        self.is_covered(cx) && self.opening.as_ref().is_some_and(|over| over.leaves.is_none())
    }

    /// The opening goes on in this window, from wherever it is.
    pub fn take_opening(&mut self, view: Entity<Opening>, cx: &mut Context<Self>) {
        let asks = cx.subscribe(&view, |this: &mut Self, _, asks: &opening::Asks, cx| match asks {
            opening::Asks::Start => this.in_window(cx, Self::leave_opening),
            opening::Asks::Over => this.opening_over(cx),
            // (This Kuvo runs: there's nothing to set up.)
            opening::Asks::TryAgain | opening::Asks::StartFresh | opening::Asks::Reinstall => {}
        });
        let starting = view.read(cx).starting();
        self.opening = Some(Over { view: view.clone(), leaves: None, _asks: asks, _reads: None });
        let (permissions, welcomed) = (self.permissions.clone(), crate::yours::now(cx).welcomed);
        view.update(cx, |opening, cx| {
            opening.set_permissions(permissions, cx);
            if welcomed {
                opening.they_know_app(cx);
            }
        });
        self.tell_opening(cx);
        if starting {
            self.in_window(cx, Self::leave_opening);
        }
        cx.notify();
    }

    /// How this computer's Kuvo stands, as the opening goes by it.
    pub(super) fn tell_opening(&mut self, cx: &mut Context<Self>) {
        let Some(view) = self.opening().cloned() else { return };
        let (free, here) = (self.free_model(cx), (self.box_state == BoxState::Connected).then(|| Here::Up(self.client.clone())));
        let came = view.read(cx).waits_for_came().then(|| self.what_came(cx)).flatten();
        view.update(cx, |opening, cx| {
            // (What this computer's Kuvo says of itself isn't for another's plans.)
            if opening.computer().is_some() {
                return;
            }
            if let Some(here) = here {
                opening.follow(here, cx);
            }
            opening.set_free(free, cx);
            if let Some(came) = came {
                opening.set_came(came, cx);
            }
        });
    }

    /// What a move from an earlier Kuvo Code brought here, once all of it is read.
    fn what_came(&self, cx: &App) -> Option<opening::Came> {
        let Reading::Ready(bots) = self.area_view(Area::Bots)?.read(cx).bots() else { return None };
        if !matches!(self.lists, Lists::Ready) {
            return None;
        }
        let chief = bots.primary.as_ref().map(|primary| &primary.bot);
        let projects: Vec<_> = self.listing.projects().values().filter(|project| project.on.is_none()).collect();
        Some(opening::Came {
            bots: bots.bots.iter().filter(|bot| Some(&bot.id) != chief).map(|bot| (bot.id.clone(), bot.name.clone().into(), bot.look.clone())).collect(),
            sessions: projects.iter().map(|project| project.total).sum::<u64>() + self.listing.chats().map_or(0, |chats| chats.total),
            projects: projects.len(),
        })
    }

    /// How it stands with a model Chief needs no account for.
    fn free_model(&self, cx: &App) -> Option<FreeModel> {
        self.primary_bot(cx)?.guide.free
    }

    /// The plans over the app: to sign in to an agent, or to see to one that's on its way.
    pub fn open_plans(&mut self, cx: &mut Context<Self>) {
        if self.opening.is_some() {
            return;
        }
        let live = self.live;
        let sign_ins = sign_ins::of_the_window(&self.client, cx).unwrap_or_else(|| cx.new(|cx| SignIns::new(live, cx)));
        // (One may have been signed in to elsewhere since they were last read.)
        sign_ins.update(cx, |sign_ins, cx| sign_ins.read(cx));
        let view = cx.new(|cx| Opening::over_app(sign_ins, live, cx));
        self.take_opening(view, cx);
    }

    /// The plans of one of your computers over the app (none: the window's own), told by what
    /// they're opened for: a first one there, or (`adds`) another account.
    pub fn open_plans_on(&mut self, asked: &PlansAsked, cx: &mut Context<Self>) {
        let adds = asked.adds;
        self.show_plans(asked.on.as_deref(), |name| Told {
            title: Some(if adds { format!("Add an account on {name}.") } else { format!("Sign in on {name}.") }.into()),
            words: Some(if adds { "Pick a plan. One you have can take a second account." } else { "Each computer has its own sign-ins. One is enough to start." }.into()),
            adds,
            goes_on: asked.goes_on.clone(),
            ..Told::default()
        }, cx);
    }

    /// The same for a session going to a computer where its agent isn't signed in: the trip goes on
    /// by itself once it is.
    pub(super) fn sign_in_before_trip(&mut self, asked: &SignInFirst, cx: &mut Context<Self>) {
        let own = self.here_key() == Some(asked.computer.as_str());
        let words = if asked.home { "The session comes home once you’re signed in." } else { "The session goes along once you’re signed in." };
        let sign_ins = self.show_plans(Some(asked.computer.as_str()).filter(|_| !own), |name| Told {
            // (Named as it was picked.)
            title: Some(format!("Sign in to {} on {}.", asked.account, if own { name } else { asked.place.as_str() }).into()),
            words: Some(words.into()),
            needs: Some(asked.key.clone()),
            ..Told::default()
        }, cx);
        if let (Some(over), Some(_)) = (&self.opening, &sign_ins) {
            let list = over.view.read(cx).list().clone();
            list.update(cx, |list, cx| list.starts_at(&asked.key, cx));
        }
        self.moves.update(cx, |moves, cx| moves.signs_in_with(&asked.target, sign_ins, cx));
    }

    /// It's signed in there: the plans have done what they were opened for.
    pub(super) fn trip_goes_on(&mut self, cx: &mut Context<Self>) {
        if let Some(view) = self.opening().filter(|view| view.read(cx).is_over_app()).cloned() {
            view.update(cx, |opening, cx| opening.start(cx));
        }
    }

    /// The plans of one of your computers over the app, told in words of their own for its name.
    /// None where they can't be: it has left your computers.
    fn show_plans(&mut self, computer: Option<&str>, told: impl FnOnce(&str) -> Told, cx: &mut Context<Self>) -> Option<Entity<SignIns>> {
        if self.opening.is_some() {
            return None;
        }
        let there = computer.map(|key| self.computer_there(key));
        let (client, place, name) = match there {
            None => (self.client.clone(), HERE_IN_WORDS.to_owned(), HERE.to_owned()),
            Some(Some((client, name))) => (client, name.clone(), name),
            // (It left your computers meanwhile: there's nothing to open.)
            Some(None) => return None,
        };
        let live = self.live;
        let sign_ins = sign_ins::on(computer, &place, client, live, cx);
        let told = Told { computer: computer.map(str::to_owned), ..told(&name) };
        let view = cx.new(|cx| Opening::over_app(sign_ins.clone(), live, cx).told(told, cx));
        self.take_opening(view, cx);
        Some(sign_ins)
    }

    /// The box of your computer `key`, wherever it stands (one asleep wakes for what it's asked),
    /// and its name.
    fn computer_there(&self, key: &str) -> Option<(BoxClient, String)> {
        let Reading::Ready(computers) = &self.computers else { return None };
        let computer = computers.iter().find(|computer| computer.key == key)?;
        Some((self.client.peer(key).unwrap_or_else(|| self.client.peer_for_owner(key, &computer.name)), computer.name.clone()))
    }

    /// What was asked for on one of your computers, from its page or from Accounts.
    pub(super) fn do_on_computer(&mut self, asked: &OnComputer, window: &mut Window, cx: &mut Context<Self>) {
        // (Nothing new opens for one it can't start on now, rather than on another computer.)
        if let OnComputer::NewSession(Some(on)) | OnComputer::NewBot(Some(on)) = asked
            && !self.runs_on.iter().any(|row| row.computer.id == *on && !row.away)
        {
            return;
        }
        match asked {
            OnComputer::Plans(asked) => self.open_plans_on(asked, cx),
            OnComputer::NewSession(on) => {
                self.landing.update(cx, |composer, cx| composer.pick_computer(on.clone(), cx));
                self.new_session(None, window, cx);
            }
            OnComputer::NewBot(on) => {
                self.open_in_bots("new", window, cx);
                if let Some(bots) = self.area_view(Area::Bots).and_then(|view| view.read(cx).page().cloned()) {
                    bots.update(cx, |bots, cx| bots.new_bot(cx).update(cx, |page, cx| page.pick_computer(on.clone(), cx)));
                }
            }
        }
    }

    // MARK: The app in its place

    /// Its way on was pressed: from here on the window is the app's.
    fn leave_opening(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(over) = self.opening.as_mut().filter(|over| over.leaves.is_none()) else { return };
        let view = over.view.clone();
        over.leaves = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(WAITS).await;
            this.update_in(cx, |this, window, cx| this.close_opening(true, window, cx)).ok();
        }));
        self.keep_sign_ins(&view, cx);
        if view.read(cx).is_over_app() || view.read(cx).knows_app() {
            // (The app is back as it was.)
            crate::yours::change(crate::yours::Change::Welcomed, cx);
            self.welcome_is_known();
            view.update(cx, |opening, cx| opening.go_away(cx));
            let focus = self.bot_chat().map_or_else(|| self.main_focus(cx), |(_, chat)| chat.focus_handle(cx));
            window.focus(&focus, cx);
            return;
        }
        self.end_welcome(cx);
        self.close_opening(false, window, cx);
    }

    /// This computer had its first minutes: said to its box, and kept on this device. The window
    /// starts on Chief, with what was signed in to on the way.
    fn end_welcome(&mut self, cx: &mut Context<Self>) {
        crate::yours::change(crate::yours::Change::Welcomed, cx);
        self.welcome_is_known();
        let client = self.client.clone();
        if self.live {
            // (Nothing waits on its answer: this device knows it by itself.)
            self.tasks.push(cx.background_executor().spawn(async move {
                client.set_welcomed(true).ok();
            }));
        } else {
            client.set_welcomed(true).ok();
        }
        self.area = Area::Sessions;
        self.open = Open::Landing;
        self.restoring = Restoring::default();
        self.read_agents_again(cx);
        let landing = self.landing.clone();
        self.show_composer(Some(&landing), cx);
        self.focus_landing = true;
        self.chief_first = true;
        self.chief_waits = None;
        // (Its bots are read now where they weren't yet.)
        if let Some(bots) = self.area_view(Area::Bots).cloned()
            && !matches!(bots.read(cx).bots(), Reading::Ready(_))
        {
            bots.update(cx, |view, cx| view.read_list(cx));
        }
        cx.notify();
    }

    fn welcome_is_known(&mut self) {
        self.welcome = Welcome::Known;
        self.welcome_answered = true;
        self.welcome_why = None;
    }

    /// Who's signed in to changed: what a new conversation can run on and the accounts' limits are
    /// read again.
    fn read_agents_again(&mut self, cx: &mut Context<Self>) {
        self.landing.update(cx, |composer, cx| composer.read_models(cx));
        if self.live {
            self.rings.update(cx, |rings, cx| rings.read_again(cx));
        }
    }

    /// The app takes the opening's place as soon as it can: it closes around Chief, into what he
    /// asks first in his chat. Where that isn't to be had (he's on another computer, something was
    /// said there before, or he doesn't come: `at_last`) the opening just goes.
    pub(super) fn close_opening(&mut self, at_last: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(view) = self.opening.as_ref().filter(|over| over.leaves.is_some()).map(|over| over.view.clone()) else { return };
        if view.read(cx).shows_app() {
            return;
        }
        if self.chief_first {
            // (Where it opens isn't a step of yours, to go back from.)
            self.restoring_now = true;
            let opened = self.open_chief(window, cx);
            self.restoring_now = false;
            if !opened && self.chief_comes(cx) && !at_last {
                return;
            }
            self.chief_first = false;
            self.focus_landing = !opened;
            // (Before it's drawn, so that he has nothing new to tell once the sidebar shows him.)
            self.tell_chat_open(cx);
        }
        let chat = self.bot_chat().map(|(bot, chat)| (bot.to_owned(), chat.clone()));
        if let Some((_, chat)) = &chat
            && !chat.read(cx).has_answered()
            && !at_last
        {
            let reads = cx.observe_in(chat, window, |this, _, window, cx| this.close_opening(false, window, cx));
            if let Some(over) = &mut self.opening {
                over._reads = Some(reads);
            }
            return;
        }
        let greets = chat.filter(|(bot, chat)| self.is_chief_here(bot, cx) && chat.read(cx).only_greets());
        let jobs = greets.as_ref().and_then(|_| view.read(cx).jobs().cloned());
        if let Some(jobs) = &jobs {
            self.keep_first_jobs(jobs.clone(), cx);
        }
        let into = greets.filter(|_| jobs.is_some() && view.read(cx).closes_around_him() && !cx.reduce_motion()).and_then(|(bot, _)| Some((self.bot_look(&bot, cx)?, bot)));
        view.update(cx, |opening, cx| match into {
            Some((look, bot)) => opening.close_into(&bot, &look, cx),
            None => opening.go_away(cx),
        });
        cx.notify();
    }

    /// The app has its place.
    fn opening_over(&mut self, cx: &mut Context<Self>) {
        self.opening = None;
        if let Some(jobs) = self.first_jobs().cloned() {
            jobs.update(cx, |jobs, cx| jobs.hold(false, cx));
        }
        self.let_go_of_sign_ins(cx);
        self.follow_first_jobs(cx);
        self.moves.update(cx, |moves, cx| moves.sign_in_put_away(cx));
        cx.notify();
    }

    /// Its box has to be updated first, which the app says with the way to do it: nothing here can go
    /// on until then. The first minutes come back to where they were once it has.
    pub(super) fn opening_is_held(&mut self, cx: &mut Context<Self>) {
        let Some(over) = &self.opening else { return };
        let (view, left) = (over.view.clone(), over.leaves.is_some());
        let opening = view.read(cx);
        let comes_back = !left && !opening.is_over_app() && !opening.knows_app();
        self.keep_sign_ins(&view, cx);
        self.opening_over(cx);
        if comes_back {
            (self.welcome, self.welcome_answered) = (Welcome::Unknown, false);
        }
        self.in_window(cx, |this, window, cx| {
            let focus = this.main_focus(cx);
            window.focus(&focus, cx);
        });
    }

    /// The window is needed for something else: the opening goes from wherever it is, and doesn't
    /// come again.
    pub fn drop_opening(&mut self, cx: &mut Context<Self>) {
        self.onboarding_suppressed = true;
        self.welcome_is_known();
        if let Some(view) = self.opening().cloned() {
            self.keep_sign_ins(&view, cx);
            self.opening_over(cx);
        }
        cx.notify();
    }

    // MARK: What's still on its way

    /// What was asked for in the opening goes on, and the column says so while it does.
    fn keep_sign_ins(&mut self, opening: &Entity<Opening>, cx: &mut Context<Self>) {
        let (sign_ins, on) = (opening.read(cx).sign_ins().clone(), opening.read(cx).computer().map(str::to_owned));
        let mut before = sign_ins.read(cx).signed_in();
        let watch = cx.observe(&sign_ins, move |this: &mut Self, sign_ins, cx| {
            let now = sign_ins.read(cx).signed_in();
            if before != now {
                before = now;
                this.read_agents_again(cx);
            }
            this.let_go_of_sign_ins(cx);
            cx.notify();
        });
        sign_ins::share(on.clone(), &sign_ins, cx);
        self.sign_ins.retain(|(of, ..)| *of != on);
        self.sign_ins.push((on, sign_ins, watch));
    }

    /// Nothing of it goes on any more.
    fn let_go_of_sign_ins(&mut self, cx: &mut Context<Self>) {
        if self.opening.is_none() {
            self.sign_ins.retain(|(_, sign_ins, _)| sign_ins.read(cx).on_its_way(cx).is_some());
        }
    }

    /// The computer something is on its way on, by its key, and what: one that waits for the person
    /// first.
    fn comes(&self, cx: &App) -> Option<(Option<String>, (SharedString, bool))> {
        let mut comes: Vec<_> = self.sign_ins.iter().filter_map(|(on, sign_ins, _)| Some((on.clone(), sign_ins.read(cx).on_its_way(cx)?))).collect();
        comes.sort_by_key(|(on, (_, asks))| (!asks, on.is_some()));
        comes.into_iter().next()
    }

    /// What's on its way, in a few words, and whether it waits for the person.
    pub(super) fn on_its_way(&self, cx: &App) -> Option<(SharedString, bool)> {
        let own = self.comes(cx).map(|(_, comes)| comes);
        own.or_else(|| self.free_model(cx).filter(|free| free.state == FreeState::Coming).map(|_| ("Getting a free model…".into(), false)))
    }

    /// The column's line for it, over the Work Queue, or its mark alone in the narrow strip. A press
    /// opens the plans, which say how it goes.
    pub(super) fn coming(&self, narrow: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (words, asks) = self.on_its_way(cx)?;
        let c = &cx.theme().colors;
        let turns = if narrow { IconSize::Large } else { IconSize::Nav };
        let mark = if asks { status_dot(c.warning).into_any_element() } else { spinner("column-coming-turns", turns, c.text_muted).into_any_element() };
        let on = self.comes(cx).and_then(|(on, _)| on);
        let open = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| match &on {
            Some(on) => this.open_plans_on(&PlansAsked { on: Some(on.clone()), adds: true, goes_on: None }, cx),
            None => this.open_plans(cx),
        });
        let line = if narrow {
            Button::mark_only("column-coming", mark, words).size(ButtonSize::Medium).on_click(open).into_any_element()
        } else {
            NavRow::new("column-coming", words).leading(mark).on_click(open).into_any_element()
        };
        Some(div().debug_selector(|| "column-coming".into()).child(line).into_any_element())
    }

    // MARK: What Chief asks first

    pub fn first_jobs(&self) -> Option<&Entity<FirstJobs>> {
        self.first_jobs.as_ref().map(|(jobs, _)| jobs)
    }

    /// Whether the person is with Chief: at what he asks first, or waiting for what he says to it.
    /// What only has to be read once comes after that.
    pub(crate) fn is_with_chief(&self, cx: &App) -> bool {
        self.bot_chat().is_some_and(|(bot, chat)| self.is_chief_here(bot, cx) && chat.read(cx).is_unanswered())
    }

    fn is_chief_here(&self, bot: &str, cx: &App) -> bool {
        self.primary_bot(cx).is_some_and(|primary| primary.bot == bot) && self.elsewhere_bot(bot, cx).is_none()
    }

    fn keep_first_jobs(&mut self, jobs: Entity<FirstJobs>, cx: &mut Context<Self>) {
        let asks = cx.subscribe(&jobs, |this: &mut Self, _, asks: &first_jobs::Asks, cx| {
            let asks = asks.clone();
            this.in_window(cx, move |this, window, cx| this.first_job_asked(asks, window, cx));
        });
        let now = self.now;
        jobs.update(cx, |jobs, _| jobs.set_now(now));
        self.first_jobs = Some((jobs, asks));
        self.follow_first_jobs(cx);
    }

    /// Chief's chat was opened, read or changed: what he asks first is in it as long as nothing else
    /// was said there, and from then on for as long as the app runs.
    pub(super) fn follow_first_jobs(&mut self, cx: &mut Context<Self>) {
        let Some(chat) = self.bot_chat.as_ref().filter(|chat| self.is_chief_here(&chat.bot, cx)) else { return };
        let (bot, view) = (chat.bot.clone(), chat.view.clone());
        if self.chief_followed.as_ref().is_none_or(|(id, _)| *id != view.entity_id()) {
            self.chief_followed = Some((view.entity_id(), cx.observe(&view, |this: &mut Self, _, cx| this.follow_first_jobs(cx))));
        }
        let Some(jobs) = self.first_jobs().cloned() else {
            if self.opening.is_none() && view.read(cx).only_greets() {
                let (client, live) = (self.client.clone(), self.live);
                let jobs = cx.new(|cx| {
                    let mut jobs = FirstJobs::new(client, live, cx);
                    jobs.look_for(cx);
                    jobs
                });
                self.keep_first_jobs(jobs, cx);
            }
            return;
        };
        let look = self.bot_look(&bot, cx);
        let mut theirs = HashSet::new();
        let (back, asked): (Vec<_>, Vec<_>) = jobs.read(cx).asked().iter().partition(|asked| view.read(cx).never_went(&asked.message, cx));
        let back: Vec<_> = back.into_iter().map(|asked| asked.id.clone()).collect();
        let stands: Vec<_> = asked.into_iter().map(|asked| (asked.id.clone(), self.job_stands(asked, &bot, &view, &mut theirs, cx))).collect();
        jobs.update(cx, |jobs, cx| {
            back.iter().for_each(|id| jobs.take_back(id, cx));
            if let Some(look) = look {
                jobs.set_chief(&bot, &look, cx);
            }
            stands.into_iter().for_each(|(id, stands)| jobs.stands(&id, stands, cx));
        });
        view.update(cx, |view, cx| view.set_first_jobs(Some(jobs), cx));
    }

    /// Chief's guide was read again: with another agent signed in to, or on its way, another may do
    /// each job.
    pub(super) fn follow_chief_guide(&mut self, cx: &mut Context<Self>) {
        self.tell_opening(cx);
        let who = self.primary_bot(cx).map(|primary| (primary.guide.sign_in.is_some(), primary.guide.comes.map(|comes| comes.name)));
        let changed = self.chief_has.replace(who.clone()).is_some_and(|before| before != who);
        let jobs = self.first_jobs().cloned().or_else(|| self.opening()?.read(cx).jobs().cloned());
        if let Some(jobs) = jobs.filter(|_| changed) {
            jobs.update(cx, |jobs, cx| jobs.look_for(cx));
        }
        self.follow_first_jobs(cx);
    }

    /// How a job Chief was asked to do stands: as the session he started for it does, once there's
    /// one; before, as his chat does. `theirs`: the sessions of the jobs asked for before it.
    fn job_stands(&self, asked: &first_jobs::Asked, chief: &str, chat: &Entity<ConversationView>, theirs: &mut HashSet<String>, cx: &App) -> Standing {
        let there = |(id, facts): &(&String, &Facts)| {
            facts.bot.as_deref() == Some(chief)
                && facts.created >= asked.at
                && !theirs.contains(*id)
                && asked.project.as_ref().is_some_and(|project| facts.project.as_ref() == Some(project) || facts.directory == *project)
        };
        if let Some((id, session)) = self.listing.sessions().iter().filter(there).min_by(|(_, a), (_, b)| a.created.total_cmp(&b.created)) {
            theirs.insert(id.clone());
            return if session.asked.is_some() {
                Standing::Back("Asks you something".into())
            } else if session.blocked.is_some() {
                Standing::Back("Stopped".into())
            } else if session.is_at_work() {
                Standing::AtWork("At work".into())
            } else {
                Standing::Done("Done".into())
            };
        }
        if chat.read(cx).was_answered(&asked.message) {
            return Standing::Done("Answered below".into());
        }
        if chat.read(cx).couldnt_go(&asked.message, cx) {
            return Standing::Back("Not sent".into());
        }
        let guide = self.primary_bot(cx).map(|primary| primary.guide).unwrap_or_default();
        match guide.comes {
            Some(comes) => Standing::Waits(format!("Waits for {}", comes.name).into()),
            None if guide.sign_in.is_some() => Standing::Fact("Waits for an agent".into()),
            None => Standing::AtWork("Starting".into()),
        }
    }

    fn first_job_asked(&mut self, asks: first_jobs::Asks, window: &mut Window, cx: &mut Context<Self>) {
        use first_jobs::{Asks, told_of};
        // (His, whatever's in the window by the time a folder is picked.)
        let Some((jobs, chat)) = self.first_jobs().cloned().zip(self.bot_chat().filter(|(bot, _)| self.is_chief_here(bot, cx)).map(|(_, chat)| chat.clone())) else { return };
        match asks {
            Asks::Say { id, project, words } => self.tell_chief(&jobs, &chat, &id, project, words, window, cx),
            Asks::Folder { id, words } => {
                let keep = chat.read(cx).composer().read(cx).keep_for_result();
                let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: false, prompt: Some("Choose".into()) });
                self.tasks.push(cx.spawn_in(window, async move |this, cx| {
                    let _keep = keep;
                    let picked = picked.await;
                    jobs.update(cx, |jobs, _| jobs.picked());
                    let Ok(Ok(Some(folders))) = picked else { return };
                    let Some(folder) = folders.into_iter().next() else { return };
                    this.update_in(cx, |this, window, cx| this.tell_chief(&jobs, &chat, &id, Some(folder.to_string_lossy().into_owned()), told_of(&folder, &words), window, cx)).ok();
                }));
            }
            Asks::Dropped { id, folder, words } => self.tell_chief(&jobs, &chat, &id, Some(folder.to_string_lossy().into_owned()), told_of(&folder, &words), window, cx),
            Asks::Begin(words) => {
                if chat.read(cx).chief().is_some_and(crate::chief::Shown::signing_in) {
                    return self.open_plans(cx);
                }
                let composer = chat.read(cx).composer().clone();
                let begun = jobs.read(cx).begins_with(composer.read(cx).field().read(cx).text());
                composer.update(cx, |composer, cx| {
                    if begun {
                        composer.field().clone().update(cx, |field, cx| field.set_text("", cx));
                    }
                    composer.restore(&words, &[], cx);
                });
                window.focus(&composer.focus_handle(cx), cx);
            }
            Asks::BringBots => self.import_bots(None, None, cx),
        }
    }

    /// Chief is told `words` for the job `id`. Where nothing answers him yet they wait there for
    /// what will, and the plans open.
    #[allow(clippy::too_many_arguments)]
    fn tell_chief(&mut self, jobs: &Entity<FirstJobs>, chat: &Entity<ConversationView>, id: &str, project: Option<String>, words: String, window: &mut Window, cx: &mut Context<Self>) {
        if jobs.read(cx).has_asked(id) {
            return;
        }
        let (jobs, in_view) = (jobs.clone(), self.bot_chat().is_some_and(|(_, now)| now == chat));
        let (session, composer) = (chat.read(cx).session().to_owned(), chat.read(cx).composer().clone());
        let draft = Draft::new(BoxClient::new_id(), words);
        let message = draft.id.clone();
        jobs.update(cx, |jobs, cx| jobs.begin(id, project, &message, cx));
        let from = jobs.read(cx).leaves_from(window, cx);
        composer.update(cx, |composer, cx| composer.queue_first(&session, draft, Vec::new(), cx));
        chat.update(cx, |chat, cx| chat.comes_from(message, from, cx));
        if in_view {
            window.focus(&chat.focus_handle(cx), cx);
        }
        jobs.update(cx, |jobs, cx| jobs.look_at_asked(window, cx));
        self.tasks.push(cx.spawn_in(window, async move |_, cx| {
            cx.background_executor().timer(LOOKS).await;
            jobs.update_in(cx, |jobs, window, cx| jobs.look_at(None, window, cx)).ok();
        }));
        if chat.read(cx).chief().is_some_and(crate::chief::Shown::signing_in) {
            self.tasks.push(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(THEN_PLANS).await;
                this.update(cx, |this, cx| this.open_plans(cx)).ok();
            }));
        }
        self.follow_first_jobs(cx);
    }
}
