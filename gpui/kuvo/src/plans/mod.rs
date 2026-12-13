//! Renting sandboxes and the work licence (#5112): what the setup's account holds, as the box says it
//! (`kuvo/account/*`, docs/architecture/account-plans.md), read once for the window and drawn in
//! three places: Plans (`page`), Settings › Account (`account`), and the offers at the sidebar's foot
//! and in the rail (`promo`). Sign-in, checkout and changes are all the box's: this draws and asks.

pub mod account;
pub mod checkout;
pub mod page;
pub mod promo;
mod sign_in;

use gpui::{Context, Task};
use kuvo_box::BoxClient;
use kuvo_box::plans::{Availability, Billing, Licence, Me, Rental, Subscription};

use crate::areas::{Reading, reading};

/// What the setup's account holds, as the box last said it.
pub struct Account {
    client: BoxClient,
    /// Read off this thread (the app), else at once (tests and shots).
    live: bool,
    /// The box answers the account's routes (`account.plans`).
    pub supported: bool,
    pub availability: Reading<Availability>,
    /// Who it's signed in as; none while not read.
    pub me: Option<Me>,
    pub subscriptions: Vec<Subscription>,
    pub licence: Option<Licence>,
    /// Why who's signed in couldn't be read, in the box's words, while it's never been read.
    pub problem: Option<String>,
    holder_away: Option<HolderAway>,
    reading: Option<Task<()>>,
}

struct HolderAway {
    title: String,
    message: String,
    label: String,
}

impl HolderAway {
    fn offered(error: &kuvo_box::Error) -> Option<Self> {
        let kuvo_box::Error::Refused(answer) = error else { return None };
        let action = answer.action.as_ref()?;
        if action.route != "kuvo/account/signin/start" { return None; }
        Some(Self { title: answer.title.clone()?, message: answer.message.clone(), label: action.label.clone() })
    }
}

/// Everything read at once.
type Read = (kuvo_box::Result<Availability>, kuvo_box::Result<Me>, Option<kuvo_box::Result<Vec<Subscription>>>, Option<kuvo_box::Result<Licence>>);

impl Account {
    pub fn new(client: BoxClient, live: bool) -> Account {
        Account { client, live, supported: false, availability: Reading::NotYet, me: None, subscriptions: Vec::new(), licence: None, problem: None, holder_away: None, reading: None }
    }

    pub fn client(&self) -> &BoxClient {
        &self.client
    }

    pub fn live(&self) -> bool {
        self.live
    }

    /// Reads it all again (the box says whether it answers first, once it's connected).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // A previous signed-out answer no longer authorizes showing account entry
        // while we recheck it, especially just after a successful verification.
        if !self.signed_in() {
            self.me = None;
            self.problem = None;
            self.holder_away = None;
        }
        self.supported = self.client.has_plans();
        if !self.supported {
            return cx.notify();
        }
        let client = self.client.clone();
        let read = move || -> Read {
            let me = client.account_me();
            let signed_in = me.as_ref().is_ok_and(|me| me.account.is_some());
            (client.availability(), me, signed_in.then(|| client.subscriptions()), signed_in.then(|| client.licence()))
        };
        if !self.live {
            let said = read();
            return self.take(said, cx);
        }
        cx.notify();
        self.reading = Some(cx.spawn(async move |this, cx| {
            let said = cx.background_executor().spawn(async move { read() }).await;
            this.update(cx, |this, cx| this.take(said, cx)).ok();
        }));
    }

    fn take(&mut self, (availability, me, subscriptions, licence): Read, cx: &mut Context<Self>) {
        self.availability = reading(availability, &self.availability);
        // (A transient failure keeps what was said; a sign-out is an answer, not a failure.)
        self.holder_away = me.as_ref().err().and_then(HolderAway::offered);
        if self.holder_away.is_some() {
            self.me = None;
        }
        self.problem = match &me {
            Err(error) if self.me.is_none() && self.holder_away.is_none() => Some(kuvo_box::accounts::said(error)),
            _ => None,
        };
        if let Ok(me) = me {
            let out = me.account.is_none();
            self.me = Some(me);
            if out {
                self.subscriptions.clear();
                self.licence = None;
            }
        }
        if let Some(Ok(subscriptions)) = subscriptions {
            self.subscriptions = subscriptions;
        }
        if let Some(Ok(licence)) = licence {
            self.licence = Some(licence);
        }
        cx.notify();
    }

    pub fn email(&self) -> Option<&str> {
        self.me.as_ref()?.account.as_ref().map(|account| account.email.as_str())
    }

    pub fn signed_in(&self) -> bool {
        self.email().is_some()
    }

    /// The rented sandboxes, those not ended.
    pub fn sandboxes(&self) -> Vec<(&Subscription, &Rental)> {
        self.subscriptions.iter().flat_map(|subscription| subscription.rentals().map(move |sandbox| (subscription, sandbox))).filter(|(_, sandbox)| sandbox.state != "ended").collect()
    }

    pub fn subscription(&self, id: &str) -> Option<&Subscription> {
        self.subscriptions.iter().find(|subscription| subscription.id == id)
    }

    /// How the work licence is held now.
    pub fn licence_now(&self) -> Held {
        let Some(licence) = self.licence.as_ref().filter(|licence| licence.active) else { return Held::None };
        match (licence.via.as_deref(), licence.subscription_id.as_deref()) {
            (Some("plan"), Some(id)) => Held::Included(id.to_owned()),
            (_, id) => Held::Own(id.map(str::to_owned)),
        }
    }

    /// A plan's price as the box says it: "$49 a month".
    pub fn plan_price(&self, plan: &str, billing: Billing) -> Option<String> {
        let Reading::Ready(availability) = &self.availability else { return None };
        availability.plan(plan)?.shown.as_ref()?.billed(billing).total(1).map(str::to_owned)
    }

    /// The licence's price on its own as the box says it: "$12 a month".
    pub fn licence_price(&self, billing: Billing) -> Option<String> {
        let Reading::Ready(availability) = &self.availability else { return None };
        availability.licence_shown.as_ref().map(|shown| shown.price(billing).to_owned())
    }

    pub fn plan_name(&self, plan: &str) -> String {
        match &self.availability {
            Reading::Ready(availability) => availability.plan(plan).map(|offer| offer.price.name.clone()),
            _ => None,
        }
        .unwrap_or_else(|| capitalised(plan))
    }

    pub fn includes_licence(&self, plan: &str) -> bool {
        matches!(&self.availability, Reading::Ready(availability) if availability.plan(plan).is_some_and(|offer| offer.includes_licence))
    }

    /// Whether the box says sales are open (paused: nothing on sale yet).
    pub fn on_sale(&self) -> bool {
        matches!(&self.availability, Reading::Ready(availability) if availability.open())
    }

    /// The lowest price on sale, as the box says it: "$19 a month".
    pub fn from_price(&self) -> Option<String> {
        let Reading::Ready(availability) = &self.availability else { return None };
        availability.from.clone()
    }
}

/// How the work licence is held.
#[derive(Clone, Debug, PartialEq)]
pub enum Held {
    None,
    /// Bought on its own (its subscription, where the box named it).
    Own(Option<String>),
    /// Included with a sandbox's plan (that subscription).
    Included(String),
}

/// A day the service writes (ISO, `2026-12-28…`) as people read it: "28 December 2026".
pub fn long_day(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
    let days = crate::time::parse_day(iso.get(..10)?)?;
    let (year, month, day) = crate::time::civil(days);
    Some(format!("{day} {} {year}", MONTHS[(month as usize).clamp(1, 12) - 1]))
}

fn capitalised(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_read_as_people_say_them() {
        assert_eq!(long_day("2026-12-28T00:00:00.000Z").as_deref(), Some("28 December 2026"));
        assert_eq!(long_day("soon"), None);
    }
}
