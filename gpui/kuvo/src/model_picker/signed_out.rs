//! The agents not signed in where the picker's models run: what's said of them in the rail, and the
//! line over their models with its Sign In, the same as at a message box
//! ([`crate::plan_list::bar`]).

use super::*;
use crate::plan_list::bar::{Asks, Needed, SignInBar};
use crate::plan_list::sign_ins;

/// How much of a mark's colour is left while its agent isn't signed in.
pub(super) const DIMMED: f32 = 0.45;
/// What's said beside one that's listed among those that run.
pub(super) const NOT_YET: &str = "Not signed in";

/// Where a picker's models are signed in to, and who's told.
#[derive(Clone)]
pub struct SignsIn {
    /// The computer they run on, by its key (none: the window's own), and its name in a sentence.
    pub on: Option<String>,
    pub place: SharedString,
    pub live: bool,
    /// Reads what's offered again (none: the picker reads for itself).
    pub read: Option<Rc<dyn Fn(&mut App)>>,
    /// Opens the list of plans there.
    pub plans: Rc<dyn Fn(&mut App)>,
}

/// The line, the same one while the picker is open: a sign-in goes on while another list is looked at.
pub(super) struct Line {
    view: Entity<SignInBar>,
    /// What it asks for was open as it was last drawn.
    card: bool,
    _watch: [Subscription; 3],
}

impl ModelPicker {
    /// Its signed-out agents can be signed in to right there.
    pub fn signs_in(mut self, signs_in: SignsIn) -> Self {
        self.signs_in = Some(signs_in);
        self
    }

    /// The line as it's shown now, if it is (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn sign_in_shown(&self) -> Option<Entity<SignInBar>> {
        self.needed().and(self.sign_in.as_ref()).map(|line| line.view.clone())
    }

    /// What's typed in its search (tests).
    #[cfg(feature = "stand-in")]
    pub fn query_typed(&self) -> &str {
        &self.query
    }

    /// The rail's agents, by their ids, those to sign in to after a `|` (tests).
    #[cfg(feature = "stand-in")]
    pub fn rails_shown(&self) -> String {
        let of = |out: bool| self.catalog.rails.iter().filter(|rail| rail.signed_out == out).map(|rail| rail.id.to_string()).collect::<Vec<_>>().join(" ");
        format!("{} | {}", of(false), of(true))
    }

    /// The sign-in the list shown waits for: an agent's own list, not one of several agents'.
    pub(super) fn waits_here(&self) -> Option<&Needs> {
        let Shown::Rail(rail) = self.shown else { return None };
        if self.notice.is_some() || !self.query.trim().is_empty() {
            return None;
        }
        let account = self.account_shown(rail).map(|account| &account.provider);
        let entry = self.catalog.entries.iter().find(|entry| entry.rail == rail && account.is_none_or(|account| entry.provider == *account))?;
        self.catalog.needs.get(entry.waits?)
    }

    /// What's said of the signed-out agent at `rail`.
    pub(super) fn not_signed_in(&self, rail: usize) -> SharedString {
        let needs = self.catalog.entries.iter().find(|entry| entry.rail == rail).and_then(|entry| self.catalog.needs.get(entry.waits?));
        match (&self.signs_in, needs) {
            (Some(at), Some(needs)) => said_of(needs, &at.place),
            _ => NOT_YET.into(),
        }
    }

    fn needed(&self) -> Option<Needed> {
        let place = &self.signs_in.as_ref()?.place;
        let needed = |key, words, note| Needed { key, words, note, waits: false, resumes: None };
        if self.catalog.nobody && self.notice.is_none() && self.query.trim().is_empty() {
            return Some(needed(None, format!("No agent is signed in on {place} yet").into(), None));
        }
        let needs = self.waits_here()?;
        let installs = (needs.first == "install").then(|| format!("Sign In installs {} first.", needs.account.program()).into());
        Some(needed(Some(sign_ins::key(needs.side == Side::Agents, &needs.account.id)), said_of(needs, place), installs))
    }

    /// The line over the list shown, where that waits for a sign-in.
    pub(super) fn sign_in_line(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<SignInBar>> {
        let needed = self.needed();
        let key_waits = |key: &str| self.catalog.needs.iter().any(|needs| sign_ins::key(needs.side == Side::Agents, &needs.account.id) == key);
        if let Some(line) = &self.sign_in {
            let gone = line.view.read(cx).needed().key.as_deref().is_some_and(|key| !key_waits(key));
            line.view.update(cx, |view, cx| match needed.clone() {
                Some(needed) => view.needs(needed, cx),
                None if gone => view.no_longer_needed(),
                None => {}
            });
        } else if let (Some(needed), Some(at), Some(client)) = (needed.clone(), self.signs_in.clone(), self.client.clone()) {
            let sign_ins = sign_ins::on(at.on.as_deref(), &at.place, client, at.live, cx);
            let view = cx.new(|cx| SignInBar::in_picker(needed, sign_ins, cx));
            let watch = [
                cx.subscribe_in(&view, window, |this: &mut Self, _, asks: &Asks, window, cx| match asks {
                    Asks::SignedIn | Asks::AnotherSignedIn => this.read_again(window, cx),
                    Asks::AnotherPlan => {
                        let plans = this.signs_in.as_ref().map(|at| at.plans.clone());
                        this.finish(window, cx);
                        if let Some(plans) = plans {
                            plans(cx);
                        }
                    }
                    Asks::Resume => {}
                }),
                cx.observe(&view, |_, _, cx| cx.notify()),
                // (A button pressed by its key and gone since, or the card put away: back to the search.)
                cx.on_focus_lost(window, |this, window, cx| {
                    let focus = this.field.focus_handle(cx);
                    window.focus(&focus, cx);
                }),
            ];
            self.sign_in = Some(Line { view, card: false, _watch: watch });
        }
        let line = self.sign_in.as_mut()?;
        let card = needed.is_some() && line.view.read(cx).has_card(cx);
        if std::mem::replace(&mut line.card, card) && !card {
            line.view.update(cx, |view, cx| view.leave(cx));
            let focus = self.field.focus_handle(cx);
            window.focus(&focus, cx);
        }
        needed.map(|_| line.view.clone())
    }

    /// Whether what a sign-in asks for is open over it.
    pub(super) fn sign_in_card(&self) -> bool {
        self.sign_in.as_ref().is_some_and(|line| line.card)
    }

    /// Signed in to: its models are read again.
    fn read_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(read) = self.signs_in.as_ref().and_then(|at| at.read.clone()) {
            // (Whoever reads for it tells it: not from within its own turn.)
            return cx.defer(move |cx| read(cx));
        }
        let (Some(client), wanted) = (self.client.clone(), self.current.clone()) else { return };
        let read = cx.background_executor().spawn(async move { client.models_offered(OfferedFor { wanted: wanted.as_ref(), ..Default::default() }) });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(offered) = read.await {
                this.update_in(cx, |this, window, cx| this.take_read(offered, window, cx)).ok();
            }
        })
        .detach();
    }
}

fn said_of(needs: &Needs, place: &str) -> SharedString {
    match needs.why.as_str() {
        "ended" => format!("Signed out on {place}"),
        _ => format!("Not signed in on {place} yet"),
    }
    .into()
}
