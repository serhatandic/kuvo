//! The setup's account as a box answers it (`kuvo/account/*`, docs/architecture/account-plans.md),
//! for tests and shots: plans and prices, signing in with a code, checkouts whose state a test
//! moves on, rented sandboxes and the work licence. Nothing real is reached.

use kuvo_protocol::paid::{self, Paid};
use serde_json::{Value, json};

/// How the work licence is held.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Licence {
    #[default]
    None,
    /// Bought on its own.
    Own,
    /// Included with the first sandbox's plan.
    Included,
}

/// A rented sandbox: its name, plan (`starter`, `pro`, `max`), `monthly` or `yearly`, state
/// (`starting`, `ready`, `renewal_failed`, `paused`…), the key of the computer it joined as (none
/// while it's getting ready), and its renewal day.
#[derive(Clone, Debug)]
pub struct Sandbox {
    pub id: String,
    pub name: String,
    pub plan: &'static str,
    pub billing: &'static str,
    pub state: &'static str,
    pub key: Option<String>,
    pub renews: &'static str,
    /// What it changes to at renewal: a plan, a billing (`pendingPlan`, `pendingBilling`).
    pub pending: (Option<&'static str>, Option<&'static str>),
    /// What its box says of it beyond the account's facts (`standby`, `line`, `banner`, `export`,
    /// `grant`), merged into it; and into its row among your computers (`reach`, `title`…).
    pub said: Value,
    pub row: Value,
    /// The sandbox its subscription is named after: itself, or the first of those bought with it.
    pub billed_with: String,
    /// Cancelled by itself: it stops on its renewal day while the others go on.
    pub ends: bool,
}

impl Sandbox {
    pub fn new(name: &str, plan: &'static str, billing: &'static str, state: &'static str, renews: &'static str) -> Sandbox {
        let key = (state != "starting").then(|| format!("key_sb_{name}"));
        Sandbox { id: format!("sb_{name}"), name: name.to_owned(), plan, billing, state, key, renews, pending: (None, None), said: json!({}), row: json!({}), billed_with: name.to_owned(), ends: false }
    }

    /// Bought in one checkout with `first`: one subscription bills them.
    pub fn with(mut self, first: &str) -> Sandbox {
        self.billed_with = first.to_owned();
        self
    }

    /// Its subscription.
    pub fn bill(&self) -> String {
        format!("sub_{}", self.billed_with)
    }

    fn goes_on(&self) -> bool {
        self.state != "ended" && !self.ends
    }

    /// Its box saying `said` of it, and `row` on its row among your computers.
    pub fn saying(mut self, said: Value, row: Value) -> Sandbox {
        self.said = said;
        self.row = row;
        self
    }

    /// Its row's overrides among your computers.
    pub fn row(&self) -> &Value {
        &self.row
    }

    /// Changing at renewal to `plan` and/or `billing`.
    pub fn changing(mut self, plan: Option<&'static str>, billing: Option<&'static str>) -> Sandbox {
        self.pending = (plan, billing);
        self
    }

    fn rental(&self) -> Value {
        let (cpus, memory, disk) = size(self.plan);
        json!({ "id": self.id, "plan": self.plan, "billing": self.billing, "state": self.state, "name": self.name, "computerKey": self.key, "region": "Frankfurt",
            "cpus": cpus, "memoryGb": memory, "diskGb": disk, "pendingPlan": self.pending.0, "pendingBilling": self.pending.1, "overCapacity": false, "endsAt": self.ends.then_some(self.renews) })
    }
}

/// The account, as the stand-in holds it.
#[derive(Clone, Debug, Default)]
pub struct Cloud {
    pub signed_in: bool,
    /// Who it's signed in as, by id and email (none: Sam, the sample account).
    pub who: Option<(&'static str, &'static str)>,
    pub refuse_me: bool,
    pub holder_away: bool,
    /// The licence's last payment didn't go through.
    pub licence_due: bool,
    /// What's paid for can't be read (the service unreachable).
    pub refuse_billing: bool,
    pub licence: Licence,
    pub sandboxes: Vec<Sandbox>,
    /// Defaults to five for the sample account.
    pub sandbox_limit: Option<u64>,
    /// Sandboxes not on sale (`sales: paused`), nor the licence unless `licence_sold` says so.
    pub paused: bool,
    /// Whether the licence is on sale by its own switch (none: a service from before it had one).
    pub licence_sold: Option<bool>,
    /// Joining a waitlist is refused (the service unreachable).
    pub refuse_waitlist: bool,
    /// Starting a checkout is refused, as the box says it: status, reason and words.
    pub refuse_hold: Option<(u16, &'static str, &'static str)>,
    /// COMPAT(2027-03-11): the stand-in plays an older box here for the app's fallbacks; goes with them.
    /// Plans as a box before #5586 says them: no words, none raised.
    pub no_words: bool,
    /// A plan sold out (`available: false`).
    pub sold_out: Option<&'static str>,
    /// An admin's grant of one sandbox of this plan: on sale to the account while sales are
    /// paused for everyone else, and its hold comes back paid, with nothing to pay.
    pub granted: Option<&'static str>,
    /// How every checkout stands when it's read (`pending` until a test moves it on).
    pub checkout: &'static str,
    /// A sandbox checkout's spot, as the service says it (none: a service before reservations):
    /// `held` with the seconds left, `ended` or `none`, and whether there's room.
    pub reservation: Option<(&'static str, Option<u32>, bool)>,
    /// How a checkout stands can't be read (this computer offline).
    pub refuse_state: bool,
    /// The checkouts asked for, by plan (or `licence`), and those let go.
    pub holds: Vec<String>,
    /// How many each checkout asked for (one where it said none).
    pub counts: Vec<u64>,
    /// The ended sandboxes checkouts were for, to bring back (`resubscribe`).
    pub resubscribed: Vec<String>,
    pub released: Vec<String>,
    /// A paid checkout is the account's first: how they heard about Kuvo may be asked; and what was
    /// answered, by its checkout.
    pub ask_heard: bool,
    pub heard: Vec<(String, Value)>,
    /// How a checkout stands is asked too often: answered 429, with the seconds to wait.
    pub limited: Option<u64>,
    /// Which plans a subscription can change to (`changes`), as the service says of each (none: a
    /// service from before it did).
    pub changes: Option<Value>,
    /// The subscriptions cancelled, changed (to which plan), and the waitlists joined; and the
    /// sandboxes cancelled by themselves.
    pub cancelled: Vec<String>,
    pub cancelled_alone: Vec<String>,
    pub changed: Vec<(String, String)>,
    /// How each of those was to be billed (`monthly`, `yearly`).
    pub rebilled: Vec<String>,
    pub waitlisted: Vec<String>,
    /// The code sent, and the emails it went to; each send's key (`idempotencyKey`).
    pub sent: Vec<String>,
    pub keys: Vec<String>,
}

fn size(plan: &str) -> (u32, u32, u32) {
    match plan {
        "starter" => (2, 4, 50),
        "pro" => (4, 8, 50),
        _ => (8, 16, 110),
    }
}

/// Each plan's words, as the account service says them (`account/src/plans.ts`).
fn pitch(plan: &str) -> &'static str {
    match plan {
        // (Three lines at the store's width, as the older service's Small pitch was.)
        "starter" => "One sandbox of your own, ready whenever you are, for overnight jobs and personal builds.",
        "pro" => "For running several agents at once.",
        _ => "For big repos, long builds and full bot teams.",
    }
}

/// What the box says into the plans for Plans to draw (`rental_shown::say_plans` there), as it
/// says them for these prices: dollars, ten months' price for a year.
fn say_plans(availability: &mut Value, rented: u64) {
    let money = |cents: u64| {
        let digits = (cents / 100).to_string();
        let whole: String = digits.chars().enumerate().flat_map(|(at, digit)| (at > 0 && (digits.len() - at) % 3 == 0).then_some(',').into_iter().chain([digit])).collect();
        if cents % 100 == 0 { format!("${whole}") } else { format!("${whole}.{:02}", cents % 100) }
    };
    for plan in availability["plans"].as_array_mut().into_iter().flatten() {
        let billed = |cents: u64, per: &str, short: &str, word: &str, under: String| json!({
            "price": money(cents), "per": per, "under": under,
            "buy": (1..=10u64).map(|n| if n == 1 { "Add".to_owned() } else { format!("Add {n} · {}{short}", money(cents * n)) }).collect::<Vec<_>>(),
            "shortTotals": (1..=10u64).map(|n| format!("{}{short}", money(cents * n))).collect::<Vec<_>>(),
            "totals": (1..=10u64).map(|n| format!("{} {word}", money(cents * n))).collect::<Vec<_>>(),
        });
        let (monthly, yearly) = (plan["monthlyCents"].as_u64().unwrap_or_default(), plan["yearlyCents"].as_u64().unwrap_or_default());
        let (cpus, memory, disk) = (plan["cpus"].as_u64().unwrap_or_default(), plan["memoryGb"].as_u64().unwrap_or_default(), plan["diskGb"].as_u64().unwrap_or_default());
        plan["shown"] = json!({
            "monthly": billed(monthly, "/ month per sandbox", "/mo", "a month", "Billed monthly, cancel anytime".into()),
            "yearly": billed(yearly, "/ year per sandbox", "/yr", "a year", format!("{} a month per sandbox, billed yearly", money(yearly / 12))),
            "specs": [{ "label": "CPUs", "value": cpus.to_string() }, { "label": "Memory", "value": format!("{memory} GB") }, { "label": "Disk", "value": format!("{disk} GB") }],
            "size": format!("{cpus} CPUs · {memory} GB memory · {disk} GB disk"),
        });
    }
    let licence = &availability["licence"];
    availability["licenceShown"] = json!({ "name": licence["name"], "monthly": format!("{} a month", money(licence["monthlyCents"].as_u64().unwrap_or_default())), "yearly": format!("{} a year", money(licence["yearlyCents"].as_u64().unwrap_or_default())),
        "monthlyShort": format!("{}/mo", money(licence["monthlyCents"].as_u64().unwrap_or_default())), "yearlyShort": format!("{}/yr", money(licence["yearlyCents"].as_u64().unwrap_or_default())) });
    availability["from"] = json!("$19 a month");
    availability["saving"] = json!("2 months free");
    let room = availability["sandboxLimit"].as_u64().unwrap().saturating_sub(rented).min(10);
    availability["room"] = json!(room);
    for plan in availability["plans"].as_array_mut().into_iter().flatten() {
        plan["most"] = json!(plan["most"].as_u64().map_or(room, |most| most.min(room)));
    }
}

impl Cloud {
    /// A checkout's answer with its spot, where the service says one.
    fn with_spot(&self, mut answer: Value) -> Value {
        if let Some((state, left, room)) = self.reservation {
            answer["reservation"] = json!({ "state": state, "room": room });
            if let Some(left) = left {
                answer["reservation"]["secondsLeft"] = json!(left);
            }
        }
        answer
    }

    /// Signed in, with `sandboxes` and the licence held as `licence`.
    pub fn signed_in(sandboxes: Vec<Sandbox>, licence: Licence) -> Cloud {
        Cloud { signed_in: true, licence, sandboxes, checkout: "pending", ..Cloud::default() }
    }

    pub fn signed_out() -> Cloud {
        Cloud { checkout: "pending", ..Cloud::default() }
    }

    fn me(&self) -> Value {
        let (id, email) = self.who.unwrap_or(("acc_1", "sam@example.com"));
        json!({ "account": { "id": id, "email": email }, "sessionId": "as_1" })
    }

    fn availability(&self) -> Value {
        let plan = |id: &str, name: &str, monthly: u64, licence: bool| {
            let (cpus, memory, disk) = size(id);
            let granted = self.signed_in && self.granted == Some(id);
            let mut plan = json!({ "id": id, "name": name, "units": cpus / 2, "currency": "USD", "monthlyCents": monthly, "yearlyCents": monthly * 10, "available": (!self.paused && self.sold_out != Some(id)) || granted, "includesLicence": licence, "cpus": cpus, "memoryGb": memory, "diskGb": disk });
            if !self.no_words {
                plan["paused"] = json!(self.paused && !granted);
            }
            if granted {
                plan["most"] = json!(1);
            }
            if !self.no_words {
                plan["pitch"] = json!(pitch(id));
                plan["recommended"] = json!(id == "pro");
            }
            plan
        };
        let mut licence = json!({ "name": "Work Licence", "currency": "USD", "monthlyCents": 1200, "yearlyCents": 12000 });
        if !self.no_words {
            licence["available"] = json!(!self.paused && self.licence_sold.unwrap_or(true));
        }
        if let Some(sold) = self.licence_sold {
            licence["onSale"] = json!(sold);
        }
        let open = !self.paused || (self.signed_in && self.granted.is_some());
        let mut availability = json!({ "sales": if open { "open" } else { "paused" }, "sandboxLimit": self.sandbox_limit.unwrap_or(5),
            "plans": [plan("starter", "Small", 1900, false), plan("pro", "Medium", 4900, true), plan("max", "Large", 9900, true)],
            "licence": licence });
        if !self.no_words {
            let rented = if self.signed_in { self.sandboxes.iter().filter(|sandbox| sandbox.state != "ended" && !self.cancelled.contains(&sandbox.bill())).count() as u64 } else { 0 };
            say_plans(&mut availability, rented);
        }
        availability
    }

    /// The sandboxes a subscription bills.
    fn billed<'a>(&'a self, bill: &'a str) -> impl Iterator<Item = &'a Sandbox> {
        self.sandboxes.iter().filter(move |sandbox| sandbox.bill() == bill)
    }

    fn subscriptions(&self) -> Vec<Value> {
        let mut subscriptions: Vec<Value> = self.sandboxes.iter().filter(|sandbox| sandbox.billed_with == sandbox.name && !self.cancelled.contains(&sandbox.bill())).map(|first| {
            let bill = first.bill();
            let shown = self.billed(&bill).find(|sandbox| sandbox.goes_on()).unwrap_or(first);
            let mut subscription = json!({ "id": bill, "kind": "sandbox", "status": "active", "billing": first.billing, "periodEnd": first.renews, "sandbox": shown.rental(),
                "sandboxes": self.billed(&bill).map(Sandbox::rental).collect::<Vec<_>>() });
            if let Some(changes) = &self.changes {
                subscription["changes"] = changes.clone();
            }
            subscription
        }).collect();
        // (What's paid for says its cost and renewal, in the box's own words.)
        let day = |of: &Value| of["periodEnd"].as_str().and_then(crate::plans::long_day);
        let availability = self.availability();
        for subscription in &mut subscriptions {
            let day = day(subscription);
            let paid = |sandbox: &mut Value| {
                if let Some(ended) = self.sandboxes.iter().find(|each| sandbox["id"] == json!(each.id) && each.state == "ended") {
                    let until = ended.said["exportUntil"].as_str().and_then(crate::plans::long_day);
                    sandbox["paid"] = match &until {
                        _ if ended.said["savingFiles"] == true => paid::ended(&paid::Ended::Saving),
                        Some(day) => paid::ended(&paid::Ended::Kept(day)),
                        None => json!({ "words": "Ended." }),
                    };
                    return;
                }
                if sandbox.get("grant").is_some() || self.sandboxes.iter().any(|each| sandbox["id"] == json!(each.id) && each.said.get("grant").is_some()) {
                    return;
                }
                let status = if sandbox["endsAt"].is_string() { "scheduled_cancel" } else { "active" };
                let yearly = sandbox["billing"] == "yearly";
                let price = availability["plans"].as_array().into_iter().flatten().find(|plan| plan["id"] == sandbox["plan"])
                    .and_then(|plan| plan[if yearly { "yearlyCents" } else { "monthlyCents" }].as_u64()).map(|cents| format!("${} a {}", cents / 100, if yearly { "year" } else { "month" }));
                sandbox["paid"] = paid::sandbox(&Paid { price: price.as_deref(), status, day: day.as_deref() }, sandbox["state"].as_str().unwrap_or_default());
            };
            paid(&mut subscription["sandbox"]);
            subscription["sandboxes"].as_array_mut().into_iter().flatten().for_each(paid);
        }
        if self.licence == Licence::Own {
            let status = if self.licence_due { "past_due" } else if self.cancelled.iter().any(|id| id == "sub_licence") { "scheduled_cancel" } else { "active" };
            let mut licence = json!({ "id": "sub_licence", "kind": "licence", "status": status, "billing": "monthly", "periodEnd": "2027-01-14T00:00:00.000Z", "sandbox": null });
            licence["paid"] = paid::licence(&Paid { price: Some("$12 a month"), status, day: day(&licence).as_deref() });
            subscriptions.push(licence);
        }
        subscriptions
    }

    fn licence(&self) -> Value {
        match self.licence {
            Licence::None => json!({ "active": false, "via": null, "subscriptionId": null }),
            Licence::Own => json!({ "active": true, "via": "subscription", "subscriptionId": "sub_licence" }),
            Licence::Included => json!({ "active": true, "via": "plan", "subscriptionId": self.sandboxes.first().map(|sandbox| format!("sub_{}", sandbox.name)) }),
        }
    }

    /// The sandboxes as your computers list them: each with its plan, by the key it joined as (or
    /// `sandbox:<id>` while it's getting ready).
    pub fn computers(&self) -> Vec<(Option<String>, Value)> {
        self.sandboxes
            .iter()
            .filter(|sandbox| !self.cancelled.contains(&sandbox.bill()))
            .map(|sandbox| {
                let mut rental = sandbox.rental();
                // (Its row says it as its status and day.)
                rental.as_object_mut().map(|rental| rental.remove("endsAt"));
                rental["subscriptionId"] = json!(sandbox.bill());
                rental["renews"] = json!(sandbox.renews);
                rental["status"] = json!(if sandbox.ends { "scheduled_cancel" } else { "active" });
                self.say_rental(sandbox, &mut rental);
                if let (Some(rental), Some(said)) = (rental.as_object_mut(), sandbox.said.as_object()) {
                    rental.extend(said.clone());
                }
                (sandbox.key.clone(), rental)
            })
            .collect()
    }

    /// What the box says of a rented computer's plan for its page (`rental_shown::say_plan`
    /// there): its price and renewal, what needs doing, cancelling it, its size. Not for an ended
    /// plan, which says its own; a granted one says its grant, and is cancelled the same way.
    fn say_rental(&self, sandbox: &Sandbox, rental: &mut Value) {
        let (cpus, memory, disk) = size(sandbox.plan);
        rental["size"] = json!(format!("{cpus} CPUs · {memory} GB memory · {disk} GB disk"));
        if sandbox.state == "ended" || sandbox.said.get("banner").is_some() {
            return;
        }
        let granted = sandbox.said.get("grant").is_some();
        let availability = self.availability();
        let offer = |plan: &str| availability["plans"].as_array().and_then(|plans| plans.iter().find(|offer| offer["id"] == plan)).cloned().unwrap_or_default();
        let name = |plan: &str| offer(plan)["name"].as_str().map(str::to_owned).unwrap_or_else(|| plan.to_owned());
        let plan = offer(sandbox.plan);
        let price = plan["shown"][sandbox.billing]["shortTotals"][0].as_str().map(str::to_owned);
        let title = format!("{} sandbox", name(sandbox.plan));
        let title = price.map_or(title.clone(), |price| format!("{title} · {price}"));
        let renews = crate::plans::long_day(sandbox.renews);
        // (A granted plan says its grant instead, and has nothing to pay; it's cancelled all the same.)
        if !granted {
            let words = paid::plan_line(
                (sandbox.plan, sandbox.billing), sandbox.pending, renews.as_deref(), sandbox.ends,
                |id| offer(id)["name"].as_str().map(str::to_owned),
                |id| offer(id)["includesLicence"].as_bool(),
            );
            rental["planLine"] = json!({ "title": title, "words": words });
        }
        let billing = |title: &str, words: &str| json!({ "title": title, "words": words, "billingLabel": "Open Billing" });
        match sandbox.state {
            _ if granted => {}
            "renewal_failed" => rental["notice"] = billing("Its renewal didn’t go through", "Update your payment method before it’s paused."),
            "paused" => rental["notice"] = billing("It’s paused", "Its renewal wasn’t paid. Pay it to start it again."),
            "failed" => rental["notice"] = json!({ "title": "It couldn’t be made", "words": "Kuvo has been told about it." }),
            _ => {}
        }
        if sandbox.ends {
            return;
        }
        let others = self.billed(&sandbox.bill()).filter(|other| other.id != sandbox.id && other.goes_on()).count();
        let rest = match others {
            0 => String::new(),
            1 => " The other sandbox billed with it goes on.".to_owned(),
            others => format!(" The {others} other sandboxes billed with it go on."),
        };
        let computer = sandbox.row.get("name").and_then(Value::as_str).unwrap_or(&sandbox.name).to_owned();
        let (message, line) = match &renews {
            Some(day) => (format!("It keeps working until {day}, then it and everything on it are deleted.{rest}"), format!("It keeps working until {day}, then it’s deleted.")),
            None => (format!("It keeps working until the end of what you paid for, then it and everything on it are deleted.{rest}"), "It keeps working until the end of what you paid for, then it’s deleted.".to_owned()),
        };
        rental["cancel"] = json!({ "label": "Cancel Sandbox", "title": format!("Cancel {computer}?"), "message": message, "heading": "Cancel this sandbox", "line": line });
        // (Also the last that goes on, while one cancelled already still runs.)
        if self.billed(&sandbox.bill()).any(|other| other.id != sandbox.id && other.state != "ended") {
            rental["cancel"]["only"] = json!(true);
        }
    }

    /// Its answer to `method route`, if it's one of the account's routes; `true`: your computers
    /// changed.
    pub fn answer(&mut self, method: &str, route: &str, body: &Value) -> Option<((u16, Value), bool)> {
        let rest = route.strip_prefix("kuvo/account/")?;
        let signed_out = || ((401, json!({ "reason": "signed_out", "message": "Sign in first." })), false);
        Some(match (method, rest) {
            ("GET", "availability") => ((200, self.availability()), false),
            ("GET", "me") if self.holder_away && !self.signed_in => ((503, json!({
                "reason": "holder_away", "title": "Signed in on Studio", "message": "Use your account here.",
                "action": {"route":"kuvo/account/signin/start","label":"Sign In"}
            })), false),
            ("GET", "me") if self.refuse_me => ((503, json!({ "reason": "account_unavailable", "message": "Your account couldn’t be read." })), false),
            ("GET", "me") if self.signed_in => ((200, self.me()), false),
            ("GET", "me") => ((200, json!({ "account": null, "sessionId": null })), false),
            ("POST", "signin/start") => {
                let email = body["email"].as_str().unwrap_or_default().to_owned();
                // (As the account service checks it: 16 to 128 of letters, digits, `_` and `-`.)
                let key = body["idempotencyKey"].as_str().unwrap_or_default().to_owned();
                if !(16..=128).contains(&key.len()) || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
                    return Some(((400, json!({ "reason": "invalid_request", "message": "The request isn’t valid." })), false));
                }
                self.keys.push(key);
                if !email.contains('@') {
                    return Some(((400, json!({ "reason": "invalid_email", "message": "That doesn’t look like an email address." })), false));
                }
                self.sent.push(email);
                ((202, json!({ "challengeId": "ch_1", "expiresAt": "2026-12-03T12:10:00.000Z", "resendAt": "2026-12-03T12:01:00.000Z" })), false)
            }
            ("POST", "signin/verify") if body["code"] == json!("ABCD1234") => {
                self.signed_in = true;
                ((200, self.me()), false)
            }
            ("POST", "signin/verify") => ((400, json!({ "reason": "wrong_code", "message": "That code isn’t right. Check it and try again.", "attemptsLeft": 4 })), false),
            ("GET", "sessions") if self.signed_in => ((200, json!({ "sessions": [{ "id": "as_1", "label": "Studio", "createdAt": "2026-12-01T09:00:00.000Z", "lastUsedAt": "2026-12-03T09:00:00.000Z", "current": true }] })), false),
            ("DELETE", "sessions/as_1") => {
                self.signed_in = false;
                ((204, Value::Null), false)
            }
            (_, _) if !self.signed_in => signed_out(),
            // (Paused, nothing is sold, as the service refuses it.)
            ("POST", "holds") if self.granted.is_some() && body["plan"].as_str() == self.granted => {
                let plan = body["plan"].as_str().unwrap_or_default().to_owned();
                self.holds.push(plan.clone());
                self.counts.push(body["count"].as_u64().unwrap_or(1));
                self.resubscribed.extend(body["resubscribe"].as_str().map(str::to_owned));
                ((201, json!({ "id": format!("hold_{}", self.holds.len()), "plan": plan, "billing": body["billing"], "units": 1, "expiresAt": "2026-12-03T12:30:00.000Z", "checkoutUrl": "https://api.kuvo.run/v1/sandbox/paid", "state": "paid" })), false)
            }
            ("POST", "holds") if self.paused => ((409, json!({ "reason": "sales_paused", "message": "It isn’t on sale right now. You can join the waitlist." })), false),
            ("POST", "licence/checkout") if !self.licence_sold.unwrap_or(!self.paused) => ((409, json!({ "reason": "sales_paused", "message": "The work licence isn’t on sale right now." })), false),
            ("POST", "holds") if self.refuse_hold.is_some() => {
                let (status, reason, message) = self.refuse_hold.unwrap_or_default();
                ((status, json!({ "reason": reason, "message": message })), false)
            }
            ("POST", "holds") => {
                let plan = body["plan"].as_str().unwrap_or_default().to_owned();
                self.holds.push(plan.clone());
                self.counts.push(body["count"].as_u64().unwrap_or(1));
                self.resubscribed.extend(body["resubscribe"].as_str().map(str::to_owned));
                ((201, self.with_spot(json!({ "id": format!("hold_{}", self.holds.len()), "plan": plan, "billing": body["billing"], "units": 1, "expiresAt": "2026-12-03T12:30:00.000Z", "checkoutUrl": format!("https://checkout.example/hold_{}", self.holds.len()) }))), false)
            }
            ("POST", "licence/checkout") => {
                self.holds.push("licence".into());
                ((201, json!({ "requestId": format!("lic_{}", self.holds.len()), "checkoutUrl": format!("https://checkout.example/lic_{}", self.holds.len()) })), false)
            }
            ("GET", hold) if hold.starts_with("holds/") && self.refuse_state => ((503, json!({ "reason": "account_unavailable", "message": "Kuvo Account isn’t available right now." })), false),
            ("GET", hold) if hold.starts_with("holds/") && self.limited.is_some() => ((429, json!({ "reason": "rate_limited", "message": "Kuvo Account couldn’t complete that request. Try again.", "retryAfterSeconds": self.limited })), false),
            ("GET", hold) if hold.starts_with("holds/") => {
                let id = hold.trim_start_matches("holds/");
                let mut answer = json!({ "id": id, "state": self.checkout });
                if self.ask_heard && self.checkout == "paid" {
                    answer["askHeard"] = json!(true);
                }
                ((200, if self.checkout == "pending" && id.starts_with("hold_") { self.with_spot(answer) } else { answer }), false)
            }
            ("POST", hold) if hold.starts_with("holds/") && hold.ends_with("/heard") => {
                self.heard.push((hold.trim_start_matches("holds/").trim_end_matches("/heard").to_owned(), body.clone()));
                ((204, Value::Null), false)
            }
            ("DELETE", hold) if hold.starts_with("holds/") => {
                self.released.push(hold.trim_start_matches("holds/").to_owned());
                ((204, Value::Null), false)
            }
            ("GET", "subscriptions" | "licence") if self.refuse_billing => ((503, json!({ "reason": "account_unavailable", "message": "Kuvo couldn’t reach your account." })), false),
            ("GET", "subscriptions") => ((200, json!({ "subscriptions": self.subscriptions() })), false),
            ("GET", "licence") => ((200, self.licence()), false),
            ("POST", "billing/portal") => ((200, json!({ "url": "https://billing.example/portal" })), false),
            ("POST", "waitlist") if self.refuse_waitlist => ((503, json!({ "reason": "account_unavailable", "message": "Kuvo Account couldn’t be reached. Try again." })), false),
            ("POST", "waitlist") => {
                self.waitlisted.push(body["plan"].as_str().unwrap_or_default().to_owned());
                ((202, json!({ "joined": true })), false)
            }
            ("POST", change) if change.starts_with("subscriptions/") && change.ends_with("/change") => {
                let id = change.trim_start_matches("subscriptions/").trim_end_matches("/change").to_owned();
                let plan = body["plan"].as_str().unwrap_or_default().to_owned();
                // (For several, all named, and a bigger one only with room for it: as the service.)
                let named = |sandbox: &Sandbox| body["sandboxes"].as_array().is_some_and(|ids| ids.contains(&json!(sandbox.id)));
                if self.billed(&id).filter(|sandbox| sandbox.goes_on()).count() > 1 && !self.billed(&id).filter(|sandbox| sandbox.goes_on()).all(named) {
                    return Some(((409, json!({ "reason": "several_sandboxes", "message": "Several sandboxes are billed together, so their plan changes together. Update Kuvo to change it. The plan stays as it is, and you weren’t charged." })), false));
                }
                if self.sold_out == Some(plan.as_str()) && self.changes.is_none() && self.billed(&id).any(|sandbox| sandbox.plan != plan) {
                    return Some(((409, json!({ "reason": "sold_out", "message": "There isn’t room for a bigger plan right now. The plan stays as it is, and you weren’t charged." })), false));
                }
                self.changed.push((id.clone(), plan));
                self.rebilled.push(body["billing"].as_str().unwrap_or_default().to_owned());
                let subscription = self.subscriptions().into_iter().find(|subscription| subscription["id"] == json!(id)).unwrap_or(Value::Null);
                ((200, subscription), true)
            }
            ("POST", cancel) if cancel.starts_with("subscriptions/") && cancel.contains("/sandboxes/") && cancel.ends_with("/cancel") => {
                let (bill, id) = cancel.trim_start_matches("subscriptions/").trim_end_matches("/cancel").split_once("/sandboxes/").unwrap_or_default();
                let Some(sandbox) = self.sandboxes.iter_mut().find(|sandbox| sandbox.id == id && sandbox.bill() == bill) else {
                    return Some(((404, json!({ "reason": "not_found", "message": "Kuvo Account couldn’t complete that request. Try again." })), false));
                };
                sandbox.ends = true;
                self.cancelled_alone.push(id.to_owned());
                let subscription = self.subscriptions().into_iter().find(|subscription| subscription["id"] == json!(bill)).unwrap_or(Value::Null);
                if !self.billed(bill).any(Sandbox::goes_on) {
                    self.cancelled.push(bill.to_owned());
                }
                ((200, subscription), true)
            }
            ("POST", cancel) if cancel.starts_with("subscriptions/") && cancel.ends_with("/cancel") => {
                let id = cancel.trim_start_matches("subscriptions/").trim_end_matches("/cancel").to_owned();
                if self.billed(&id).filter(|sandbox| sandbox.state != "ended").count() > 1 {
                    return Some(((409, json!({ "reason": "several_sandboxes", "message": "Several sandboxes are billed together. Update Kuvo to cancel one of them." })), false));
                }
                let subscription = self.subscriptions().into_iter().find(|subscription| subscription["id"] == json!(id)).unwrap_or(Value::Null);
                self.cancelled.push(id);
                ((200, subscription), true)
            }
            _ => ((404, json!({ "message": "Not found." })), false),
        })
    }
}
