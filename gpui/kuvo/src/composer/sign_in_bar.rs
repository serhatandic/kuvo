//! The sign-in a message box waits for: the bar that says so ([`crate::plan_list::bar`]), in the
//! box's place in a conversation, and under it where a new one is started.

use super::*;
use crate::launch::HERE_IN_WORDS;
use crate::plan_list::bar::{Asks, Needed, SignInBar};
use crate::plan_list::{PlansAsked, sign_ins};
use kuvo_box::accounts::SIGN_IN_WAITS;
use kuvo_box::models::Needs;
use kuvo_box::queue::Action;

/// How long after a sign-in its conversation is read again, while it's still said to wait for it.
const SETTLES: [Duration; 2] = [Duration::from_secs(2), Duration::from_secs(8)];

pub(super) struct Bar {
    /// The computer it's for, by its key (none: the window's own).
    on: Option<String>,
    view: Entity<SignInBar>,
    settling: Option<Task<()>>,
    _asks: Subscription,
}

impl Composer {
    /// The computer it runs on, by its key (none: the window's own), and its name in a sentence.
    fn runs_there(&self) -> (Option<String>, SharedString) {
        let named = |name: Option<String>| name.map_or(HERE_IN_WORDS.into(), SharedString::from);
        match &self.target {
            Target::Session { .. } | Target::New(StartIn::Side(_)) => (self.session_on.clone(), named(self.session_on_name.clone())),
            _ => (self.on.clone(), named(self.on.as_ref().map(|key| self.runs_on_name(Some(key))))),
        }
    }

    /// The sign-in it waits for, as its box says. None where nothing is missing, where it isn't
    /// known, and while something else is to be done here first.
    pub fn needed(&self) -> Option<Needed> {
        if self.away_line.is_some() || self.editing.is_some() || self.read_only || self.running || self.picking.is_some() {
            return None;
        }
        let (_, place) = self.runs_there();
        let says = |needs: &Needs, waits| Needed { key: Some(sign_ins::key(needs.side == Side::Agents, &needs.account.id)), words: needs.words_on(&place).into(), waits, resumes: None };
        match &self.target {
            Target::GroupChat { .. } => None,
            Target::Session { .. } => {
                if let Some(needs) = &self.queue_needs {
                    return Some(Needed { resumes: self.queue_resumes.clone(), ..says(needs, true) });
                }
                let state = self.models.state.as_ref()?;
                if state.choose && self.models.offered.as_ref().is_some_and(|offered| offered.nobody) {
                    return Some(nobody(&place));
                }
                state.needs.as_ref().map(|needs| says(needs, false)).or_else(|| (!self.client.advertises(SIGN_IN_WAITS)).then(|| from_an_older_box(state, &place)).flatten())
            }
            Target::New(_) | Target::NewBot => {
                let offered = self.models.offered.as_ref()?;
                match self.model() {
                    Some(model) => offered.needs_of(&model).map(|needs| says(needs, false)),
                    None => offered.nobody.then(|| nobody(&place)),
                }
            }
        }
    }

    /// What its conversation's queue is held for, where that's a sign-in; and what tries it again as
    /// it is, where its box offers that.
    pub(crate) fn set_queue_needs(&mut self, needs: Option<Needs>, resumes: Option<Action>, cx: &mut Context<Self>) {
        if self.queue_resumes != resumes {
            self.queue_resumes = resumes;
            cx.notify();
        }
        if self.queue_needs != needs {
            let ended = needs.is_none();
            self.queue_needs = needs;
            if ended {
                // (Stopped, taken back or gone: what its box said of the model was said of what waited.)
                self.read_what_runs(cx);
            }
            cx.notify();
        }
    }

    /// The bar as it's shown now, if it is.
    pub fn sign_in_bar_shown(&self) -> Option<Entity<SignInBar>> {
        self.needed().and(self.sign_in_bar.as_ref()).map(|bar| bar.view.clone())
    }

    /// The bar for what it waits for, the same one until it's signed in to.
    pub fn sign_in_bar(&mut self, cx: &mut Context<Self>) -> Option<Entity<SignInBar>> {
        let Some(needed) = self.needed() else {
            self.sign_in_bar = None;
            return None;
        };
        let (on, place) = self.runs_there();
        if let Some(bar) = self.sign_in_bar.as_ref().filter(|bar| bar.on == on) {
            bar.view.update(cx, |bar, cx| bar.needs(needed, cx));
            return Some(bar.view.clone());
        }
        let sign_ins = sign_ins::on(on.as_deref(), &place, self.client.clone(), self.live, cx);
        let view = cx.new(|cx| SignInBar::new(needed, sign_ins, cx));
        let asks = cx.subscribe(&view, |this: &mut Self, _, asks: &Asks, cx| match asks {
            Asks::AnotherPlan => {
                let goes_on = match &this.target {
                    Target::Session { id, .. } => Some(id.clone()),
                    _ => {
                        this.before_another = this.models.offered.as_ref().map(|offered| offered.models.iter().map(|model| model.provider_id.clone()).collect());
                        None
                    }
                };
                cx.emit(ComposerEvent::Plans(PlansAsked { on: this.runs_there().0, adds: false, goes_on }));
            }
            Asks::Resume => cx.emit(ComposerEvent::Resume),
            Asks::SignedIn => this.signed_in_there(cx),
            Asks::AnotherSignedIn => this.read_what_runs(cx),
        });
        self.sign_in_bar = Some(Bar { on, view: view.clone(), settling: None, _asks: asks });
        Some(view)
    }

    /// Its account was signed in to: its box says that this goes on, at once or in a moment.
    fn signed_in_there(&mut self, cx: &mut Context<Self>) {
        self.read_what_runs(cx);
        let settling = cx.spawn(async move |this, cx| {
            for wait in SETTLES {
                cx.background_executor().timer(wait).await;
                let waits = this.update(cx, |this, cx| {
                    let waits = this.needed().is_some();
                    if waits {
                        this.read_what_runs(cx);
                    }
                    waits
                });
                if !waits.unwrap_or(false) {
                    return;
                }
            }
            // (Still said to wait: as before, with its Sign In.)
            cx.background_executor().timer(SETTLES[0]).await;
            this.update(cx, |this, cx| {
                if let Some(bar) = &this.sign_in_bar {
                    bar.view.update(cx, |bar, cx| bar.still_needed(cx));
                }
            })
            .ok();
        });
        if let Some(bar) = &mut self.sign_in_bar {
            bar.settling = Some(settling);
        }
    }

    pub(crate) fn read_what_runs(&mut self, cx: &mut Context<Self>) {
        if self.live {
            return self.read_models(cx);
        }
        #[cfg(feature = "stand-in")]
        self.read_at_once(cx);
    }

    /// Another plan was signed in to for a new one: it starts on that one's, not on the model that
    /// waited.
    pub(super) fn follow_another_plan(&mut self) {
        let (Some(before), Some(offered)) = (&self.before_another, &self.models.offered) else { return };
        let Some(first) = offered.models.iter().find(|model| model.is_offered() && !before.contains(&model.provider_id)) else { return };
        let starts = offered.starting.as_ref().and_then(Option::as_ref).is_some_and(|model| model.provider_id == first.provider_id);
        self.picked = (!starts).then(|| first.reference());
        self.before_another = None;
    }
}

/// Nobody uses any agent there, or on another computer.
fn nobody(place: &str) -> Needed {
    Needed { key: None, words: format!("No agent is signed in on {place} yet.").into(), waits: false, resumes: None }
}

/// COMPAT(2027-06-27): a box from before `sign-in.waits` says what's missing and of which account,
/// and refuses what's sent meanwhile: these words are the app's.
fn from_an_older_box(state: &ModelState, place: &str) -> Option<Needed> {
    if state.runs || state.choose || state.model.is_none() {
        return None;
    }
    let account = state.account.as_ref()?;
    let name = match &account.label {
        Some(label) if !account.name.contains(label.as_str()) => format!("{} · {label}", account.name),
        _ => account.name.clone(),
    };
    let words = match state.missing.as_deref()? {
        "signIn" => format!("{name} isn’t signed in on {place}."),
        "key" => format!("{name} has no key on {place} yet."),
        "install" => format!("{name} isn’t installed on {place} yet."),
        _ => return None,
    };
    Some(Needed { key: Some(sign_ins::key(kuvo_ui::icon::is_agent_provider(&account.id), &account.id)), words: words.into(), waits: false, resumes: None })
}
