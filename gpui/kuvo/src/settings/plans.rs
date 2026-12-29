//! Signing in to agents, as Settings has it: the plans on the page of a computer where no agent can
//! work yet, an account signed in to again at its own row in Accounts, and which computer Add
//! Account is for.

use gpui::{AnyElement, AppContext as _, Context, Entity, IntoElement as _, Subscription};
use kuvo_box::accounts::Side as AccountSide;
use kuvo_box::areas::Computer;

use super::rows::{Act, MenuPick, Step};
use crate::plan_list::PlansAsked;
use super::{ACCOUNTS, Item, OnComputer, Pick, Reading, SettingsView, Side, Standing, described};
use crate::launch::HERE_IN_WORDS;
use crate::plan_list::account_row::{AccountRow, Over};
use crate::plan_list::computer_plans::{Asks, ComputerPlans};
use crate::plan_list::sign_ins::{self, SignIns};

/// The plans on the page of the computer `on` (none: the window's).
pub(super) struct Plans {
    on: Option<String>,
    view: Entity<ComputerPlans>,
    _watch: [Subscription; 2],
}

/// An account signed in to at its row: on which computer, and its key there.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct At {
    computer: Option<String>,
    key: String,
}

pub(super) type AccountRows = std::collections::HashMap<At, (Entity<AccountRow>, [Subscription; 2])>;

impl SettingsView {
    /// The sign-ins of one of your computers, while this app reaches it.
    fn sign_ins_on(&self, computer: Option<&str>, cx: &mut Context<Self>) -> Option<Entity<SignIns>> {
        let Some(key) = computer else { return Some(sign_ins::on(None, HERE_IN_WORDS, self.home.clone(), self.live, cx)) };
        let (client, name) = self.computer_client(key).or_else(|| Some((self.home.peer(key)?, "that computer".to_owned())))?;
        Some(sign_ins::on(Some(key), &name, client, self.live, cx))
    }

    // MARK: A computer's page

    /// Whether the page shown has a computer's plans on it: where no agent can work there yet. They
    /// stay as one is signed in to, and go as the page is left.
    pub(super) fn settle_plans(&mut self, on_its_page: bool, cx: &mut Context<Self>) -> bool {
        if !on_its_page || self.plans.as_ref().is_some_and(|plans| plans.on != self.computer) {
            self.plans = None;
        }
        let reached = on_its_page && self.standing == Standing::Reached;
        let needed = matches!(self.pages.get("computer"), Some(Reading::Ready(page)) if page.row(described::NO_AGENT).is_some());
        if reached && needed && self.plans.is_none() {
            let on = self.computer.clone();
            if let Some(sign_ins) = self.sign_ins_on(on.as_deref(), cx) {
                let name = self.computer_name();
                let view = cx.new(|cx| ComputerPlans::new(sign_ins, name.into(), cx));
                let of = on.clone();
                let asked = cx.subscribe(&view, move |this: &mut Self, _, asks: &Asks, cx| match asks {
                    Asks::More => cx.emit(OnComputer::Plans(PlansAsked { on: of.clone(), ..PlansAsked::default() })),
                    Asks::NewSession => cx.emit(OnComputer::NewSession(of.clone())),
                    Asks::NewBot => cx.emit(OnComputer::NewBot(of.clone())),
                    Asks::ReadAgain => this.read_page("computer", cx),
                });
                let drawn = cx.observe(&view, |this: &mut Self, _, cx| this.drawn_again(|item| matches!(item, Item::Plans), cx));
                self.plans = Some(Plans { on, view, _watch: [asked, drawn] });
            }
        }
        reached && self.plans.is_some()
    }

    /// The plans on the page shown (tests and shots too).
    pub fn plans(&self) -> Option<&Entity<ComputerPlans>> {
        self.plans.as_ref().map(|plans| &plans.view)
    }

    /// The items that are `which` have another height, maybe: they're laid out again.
    fn drawn_again(&mut self, which: impl Fn(&Item) -> bool, cx: &mut Context<Self>) {
        for (ix, item) in self.items.iter().enumerate() {
            if which(item) {
                self.list.splice(ix..ix + 1, 1);
            }
        }
        cx.notify();
    }

    // MARK: An account in Accounts

    /// Sign In on an account. At its row in Accounts it's done there; from anywhere else that row is
    /// shown. A computer without the account gets the plans.
    pub(super) fn sign_in_at(&mut self, side: AccountSide, account: &str, computer: Option<String>, cx: &mut Context<Self>) {
        let computer = computer.or_else(|| self.computer.clone().filter(|_| self.side == Side::Computer));
        let agent = side == AccountSide::Agents;
        let known = format!("account-{}-{account}", if agent { "agents" } else { "engine" });
        let row = match &self.accounts {
            Reading::Ready(page) => described::account_row(page, &known, computer.as_deref().unwrap_or_default()),
            _ => None,
        };
        // (Not read yet: it's found once it is.)
        if self.place() != ACCOUNTS && (row.is_some() || !matches!(self.accounts, Reading::Ready(_))) {
            cx.emit(Pick { place: ACCOUNTS.to_owned(), record: true });
            return self.reveal_account(&known, computer.as_deref().unwrap_or_default(), cx);
        }
        // (An account no agent is for, GitHub's for Work Queue, is a row of its own there.)
        let offered = matches!(&self.accounts, Reading::Ready(page) if described::offers_sign_in(page, side, account, computer.as_deref()));
        // (OpenCode runs on its providers' accounts: which of them is the list's to ask.)
        let through_others = agent && account == kuvo_box::welcome::OPENCODE;
        if through_others || row.is_none() && !offered {
            return cx.emit(OnComputer::Plans(PlansAsked { on: computer, adds: true, goes_on: None }));
        }
        let Some(sign_ins) = self.sign_ins_on(computer.as_deref(), cx) else {
            self.problem = Some("That computer isn’t answering.".to_owned().into());
            return self.rebuild(cx);
        };
        let at = At { computer, key: sign_ins::key(agent, account) };
        let row = cx.new(|cx| AccountRow::new(sign_ins, at.key.clone(), cx));
        let over = at.clone();
        let watch = [
            cx.subscribe(&row, move |this: &mut Self, row, _: &Over, cx| {
                // (Signed in: its button doesn't come back before Accounts says so.)
                if !row.read(cx).is_in(cx) {
                    this.account_rows.remove(&over);
                }
                this.read_accounts(cx);
                this.drawn_again(|item| matches!(item, Item::Row { .. }), cx);
            }),
            cx.observe(&row, |this: &mut Self, _, cx| this.drawn_again(|item| matches!(item, Item::Row { .. }), cx)),
        ];
        self.account_rows.insert(at, (row, watch));
        self.drawn_again(|item| matches!(item, Item::Row { .. }), cx);
    }

    /// What stands where a button that signs in was, while that goes on.
    pub(super) fn signing_in(&self, act: Option<&Act>) -> Option<AnyElement> {
        let Some(Act::SignIn { side, account, computer }) = act else { return None };
        let at = At { computer: computer.clone(), key: sign_ins::key(*side == AccountSide::Agents, account) };
        self.account_rows.get(&at).map(|(row, _)| row.clone().into_any_element())
    }

    /// Accounts was read: the rows signed in to are as it says now.
    pub(super) fn let_go_of_signed_in(&mut self, cx: &mut Context<Self>) {
        self.account_rows.retain(|_, (row, _)| !row.read(cx).is_in(cx));
    }

    /// The sign-ins going on at their rows (tests and shots).
    pub fn account_rows(&self) -> impl Iterator<Item = &Entity<AccountRow>> {
        self.account_rows.values().map(|(row, _)| row)
    }

    // MARK: Add Account

    /// What Add Account… does: which of your computers it's for, where there are several, then the
    /// plans there. One that isn't reached is off, and says so.
    pub(super) fn add_account(&self, mut step: Step) -> Step {
        let plans = |on: Option<String>| Act::Plans { on };
        (step.act, step.picks) = match &self.computers {
            Reading::Ready(computers) if computers.len() > 1 => {
                let pick = |computer: &Computer| {
                    let why = (!computer.here).then(|| not_now(computer)).flatten();
                    let name = if computer.here { &self.this_box } else { &computer.name };
                    MenuPick {
                        label: format!("On {name}"),
                        icon: Some(if computer.sandbox.is_some() { super::IconName::Cloud } else { super::IconName::Computer }),
                        act: why.is_none().then(|| plans((!computer.here).then(|| computer.key.clone()))),
                        divider: false,
                        heading: None,
                        detail: why.map(str::to_owned),
                    }
                };
                (None, computers.iter().map(pick).collect())
            }
            Reading::NotYet => (None, Vec::new()),
            _ => (Some(plans(None)), Vec::new()),
        };
        step
    }
}

/// Why no account can be added on a computer now. (One asleep wakes for it.)
fn not_now(computer: &Computer) -> Option<&'static str> {
    let wakes = computer.sandbox.as_ref().is_some_and(|rental| rental.standby.is_some());
    match computer.reach.as_str() {
        _ if computer.is_older() => Some("It needs a newer Kuvo first"),
        "connected" => None,
        _ if wakes => None,
        "connecting" => Some("Connecting…"),
        _ => Some("Away"),
    }
}
