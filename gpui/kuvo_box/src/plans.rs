//! Kuvo Account, as the box holds it for the whole setup (`kuvo/account/*`, feature
//! `account.plans`, docs/architecture/account-plans.md): the plans and their prices, signing in
//! with an emailed code, a checkout opened in the browser and how it stands, the rented sandboxes
//! and the work licence. The app never reaches the account service itself, and never sees the
//! credential: every fact here is the box's.

use serde::Deserialize;
use serde_json::json;

use crate::client::BoxClient;
use crate::error::{Error, Result};
use crate::transport::Request;

/// The feature a box advertises when it answers these routes.
pub const FEATURE: &str = "account.plans";

/// `monthly` or `yearly`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Billing {
    #[default]
    Monthly,
    Yearly,
}

impl Billing {
    pub fn id(self) -> &'static str {
        match self {
            Billing::Monthly => "monthly",
            Billing::Yearly => "yearly",
        }
    }
}

/// A price in a currency's smallest unit, monthly and yearly.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Price {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub currency: String,
    #[serde(default)]
    pub monthly_cents: u64,
    #[serde(default)]
    pub yearly_cents: u64,
    /// A launch price: kept by whoever subscribes at it, while they stay subscribed.
    #[serde(default)]
    pub launch_price: bool,
}

impl Price {
    pub fn cents(&self, billing: Billing) -> u64 {
        match billing {
            Billing::Monthly => self.monthly_cents,
            Billing::Yearly => self.yearly_cents,
        }
    }
}

/// One plan on sale (`starter`, `pro`, `max`), its price and, where the service says, its size.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanOffer {
    pub id: String,
    #[serde(flatten)]
    pub price: Price,
    #[serde(default)]
    pub available: bool,
    #[serde(default)]
    pub includes_licence: bool,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_gb: Option<u32>,
    #[serde(default)]
    pub disk_gb: Option<u32>,
    /// Capacity it takes, in the smallest plan's steps (its power beside the others).
    #[serde(default)]
    pub units: f64,
    /// What it's for, in one line (none from a box or service before #5586).
    #[serde(default)]
    pub pitch: Option<String>,
    /// What it gets you, in a few short points.
    #[serde(default)]
    pub points: Vec<String>,
    /// A limit worth knowing, said quietly under the points ("Personal projects only").
    #[serde(default)]
    pub note: Option<String>,
    /// The plan Plans raises as the one to pick.
    #[serde(default)]
    pub recommended: bool,
}

/// The work licence on its own: its price, and whether it can be picked now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct LicenceOffer {
    #[serde(flatten)]
    pub price: Price,
    /// Whether it can be bought now (none from a box or service before #5586: while sales are open).
    #[serde(default)]
    pub available: Option<bool>,
}

impl std::ops::Deref for LicenceOffer {
    type Target = Price;

    fn deref(&self) -> &Price {
        &self.price
    }
}

/// What's on sale now (`GET kuvo/account/availability`).
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Availability {
    /// `open` or `paused`.
    #[serde(default)]
    pub sales: String,
    #[serde(default)]
    pub plans: Vec<PlanOffer>,
    #[serde(default)]
    pub licence: LicenceOffer,
    #[serde(default)]
    pub sandbox_limit: Option<u32>,
}

impl Availability {
    pub fn plan(&self, id: &str) -> Option<&PlanOffer> {
        self.plans.iter().find(|plan| plan.id == id)
    }

    pub fn open(&self) -> bool {
        self.sales == "open"
    }

    /// Whether the licence on its own can be picked now, as the box says (an older box: while
    /// sales are open).
    pub fn licence_available(&self) -> bool {
        self.licence.available.unwrap_or_else(|| self.open())
    }

    /// The plan Plans raises, where the box says one.
    pub fn recommended(&self) -> Option<&PlanOffer> {
        self.plans.iter().find(|plan| plan.recommended)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Identity {
    pub id: String,
    pub email: String,
}

/// Who the setup is signed in as (`GET kuvo/account/me`): none, signed out.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Me {
    #[serde(default)]
    pub account: Option<Identity>,
    #[serde(default)]
    pub session_id: Option<String>,
}

/// A code sent by email (`POST kuvo/account/signin/start`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Challenge {
    pub challenge_id: String,
    #[serde(default)]
    pub expires_at: String,
    #[serde(default)]
    pub resend_at: String,
}

/// A device signed in to the account (`GET kuvo/account/sessions`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSession {
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub last_used_at: String,
    #[serde(default)]
    pub current: bool,
}

/// A checkout under way: a sandbox's hold (`POST kuvo/account/holds`) or the licence's
/// (`POST kuvo/account/licence/checkout`), by the id its state is read with.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Checkout {
    pub id: String,
    pub url: String,
}

/// How a checkout stands (`GET kuvo/account/holds/:id`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckoutState {
    #[default]
    Pending,
    Paid,
    Declined,
    Cancelled,
    Expired,
}

/// A rented sandbox, as the subscription and the computer list carry it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rental {
    pub id: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub billing: Billing,
    /// `starting`, `ready` (or the service's older `live`), `failed`, `renewal_failed`, `paused`,
    /// `ended`.
    #[serde(default)]
    pub state: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub computer_key: Option<String>,
    #[serde(default)]
    pub region: Option<String>,
    #[serde(default)]
    pub cpus: Option<u32>,
    #[serde(default)]
    pub memory_gb: Option<u32>,
    #[serde(default)]
    pub disk_gb: Option<u32>,
    #[serde(default)]
    pub pending_plan: Option<String>,
    #[serde(default)]
    pub pending_billing: Option<Billing>,
    #[serde(default)]
    pub over_capacity: bool,
    /// On a computer's row: its subscription, renewal date (ISO) and billing status.
    #[serde(default)]
    pub subscription_id: Option<String>,
    #[serde(default)]
    pub renews: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
}

impl Rental {
    /// Still being made, or made and not yet joined.
    pub fn getting_ready(&self) -> bool {
        self.state == "starting"
    }

    pub fn ready(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "live")
    }
}

/// A subscription of the account (`GET kuvo/account/subscriptions`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Subscription {
    pub id: String,
    /// `sandbox` or `licence`.
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub billing: Billing,
    #[serde(default)]
    pub period_end: Option<String>,
    #[serde(default)]
    pub sandbox: Option<Rental>,
}

/// Whether the work licence is held (`GET kuvo/account/licence`): bought on its own
/// (`via: subscription`) or with a plan (`via: plan`, `subscription_id` that plan's).
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Licence {
    #[serde(default)]
    pub active: bool,
    #[serde(default)]
    pub via: Option<String>,
    #[serde(default)]
    pub subscription_id: Option<String>,
}

impl BoxClient {
    /// Whether this box holds the setup's account (`account.plans`).
    pub fn has_plans(&self) -> bool {
        self.advertises(FEATURE)
    }

    pub fn availability(&self) -> Result<Availability> {
        self.get("kuvo/account/availability")
    }

    pub fn account_me(&self) -> Result<Me> {
        self.get("kuvo/account/me")
    }

    /// Sends an 8-character code to `email`; `key` stays the same when the same send is tried again.
    pub fn sign_in_start(&self, email: &str, key: &str) -> Result<Challenge> {
        self.value(&Request::post("kuvo/account/signin/start", json!({ "email": email, "idempotencyKey": key })))
    }

    pub fn sign_in_verify(&self, challenge: &str, code: &str) -> Result<Me> {
        self.value(&Request::post("kuvo/account/signin/verify", json!({ "challengeId": challenge, "code": code })))
    }

    pub fn account_sessions(&self) -> Result<Vec<AccountSession>> {
        #[derive(Deserialize)]
        struct Answer {
            sessions: Vec<AccountSession>,
        }
        Ok(self.get::<Answer>("kuvo/account/sessions")?.sessions)
    }

    /// Signs a device out; the current one signs the whole setup out.
    pub fn end_account_session(&self, id: &str) -> Result<()> {
        self.nothing(&Request::delete(format!("kuvo/account/sessions/{id}")))
    }

    /// Holds a sandbox of `plan` and opens its checkout.
    pub fn hold(&self, plan: &str, billing: Billing) -> Result<Checkout> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            id: String,
            checkout_url: String,
        }
        let answer: Answer = self.value(&Request::post("kuvo/account/holds", json!({ "plan": plan, "billing": billing.id() })))?;
        Ok(Checkout { id: answer.id, url: answer.checkout_url })
    }

    /// The licence's own checkout.
    pub fn licence_checkout(&self, billing: Billing) -> Result<Checkout> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            request_id: String,
            checkout_url: String,
        }
        let answer: Answer = self.value(&Request::post("kuvo/account/licence/checkout", json!({ "billing": billing.id() })))?;
        Ok(Checkout { id: answer.request_id, url: answer.checkout_url })
    }

    pub fn checkout_state(&self, id: &str) -> Result<CheckoutState> {
        #[derive(Deserialize)]
        struct Answer {
            state: CheckoutState,
        }
        Ok(self.get::<Answer>(&format!("kuvo/account/holds/{id}"))?.state)
    }

    /// Lets a checkout go (not a subscription's cancellation).
    pub fn release_checkout(&self, id: &str) -> Result<()> {
        self.nothing(&Request::delete(format!("kuvo/account/holds/{id}")))
    }

    pub fn subscriptions(&self) -> Result<Vec<Subscription>> {
        #[derive(Deserialize)]
        struct Answer {
            subscriptions: Vec<serde_json::Value>,
        }
        // (One a newer service words in a way this can't read is left out, not the whole list.)
        Ok(self.get::<Answer>("kuvo/account/subscriptions")?.subscriptions.into_iter().filter_map(|subscription| serde_json::from_value(subscription).ok()).collect())
    }

    /// Changes a subscription: a sandbox's plan and billing, or (no plan) the licence's billing.
    pub fn change_subscription(&self, id: &str, plan: Option<&str>, billing: Billing) -> Result<Subscription> {
        let mut body = json!({ "billing": billing.id() });
        if let Some(plan) = plan {
            body["plan"] = plan.into();
        }
        self.value(&Request::post(format!("kuvo/account/subscriptions/{id}/change"), body))
    }

    /// Cancels at the end of what's paid for.
    pub fn cancel_subscription(&self, id: &str) -> Result<Subscription> {
        self.value(&Request::post(format!("kuvo/account/subscriptions/{id}/cancel"), json!({})))
    }

    /// Where invoices and the payment method are, to open in the browser.
    pub fn billing_portal(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Answer {
            url: String,
        }
        Ok(self.value::<Answer>(&Request::post("kuvo/account/billing/portal", json!({})))?.url)
    }

    pub fn licence(&self) -> Result<Licence> {
        self.get("kuvo/account/licence")
    }

    /// Tell me when `plan` is back (signed in: the account's email).
    pub fn join_waitlist(&self, plan: &str) -> Result<()> {
        self.nothing(&Request::post("kuvo/account/waitlist", json!({ "plan": plan })))
    }

    /// An answer with nothing to read (204), or what the box refused.
    fn nothing(&self, request: &Request) -> Result<()> {
        let response = self.send(request)?;
        if response.is_success() {
            return Ok(());
        }
        Err(Error::Refused(crate::error::Refusal::from_answer(response.status, &response.body)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn availability_reads_the_box_s_prices_and_sizes() {
        let said: Availability = serde_json::from_str(r#"{"sales":"open","sandboxLimit":3,"plans":[{"id":"pro","name":"Pro","units":2,"currency":"USD","monthlyCents":4900,"yearlyCents":49000,"available":true,"includesLicence":true,"cpus":4,"memoryGb":8,"diskGb":80}],"licence":{"name":"Work Licence","currency":"USD","monthlyCents":1200,"yearlyCents":12000}}"#).unwrap();
        let pro = said.plan("pro").unwrap();
        assert_eq!((pro.price.name.as_str(), pro.price.cents(Billing::Yearly), pro.includes_licence, pro.cpus), ("Pro", 49000, true, Some(4)));
        assert_eq!(said.licence.cents(Billing::Monthly), 1200);
        assert!(said.open());
        assert!(!pro.price.launch_price && !said.licence.launch_price, "no launch price unless the box says so");
        let launch: Availability = serde_json::from_str(r#"{"sales":"paused","plans":[{"id":"starter","name":"Starter","monthlyCents":1900,"yearlyCents":19000,"available":false,"includesLicence":false,"launchPrice":true}],"licence":{"name":"Work licence","monthlyCents":1200,"yearlyCents":12000,"launchPrice":true}}"#).unwrap();
        assert!(!launch.open() && launch.plan("starter").unwrap().price.launch_price && launch.licence.launch_price);
    }

    #[test]
    fn a_subscription_reads_its_sandbox_and_a_signed_out_me_reads_none() {
        let said: Subscription = serde_json::from_str(r#"{"id":"sub_1","kind":"sandbox","status":"active","billing":"yearly","periodEnd":null,"sandbox":{"id":"sb_1","plan":"max","billing":"yearly","state":"live","pendingPlan":null,"pendingBilling":null,"overCapacity":false,"computerKey":null}}"#).unwrap();
        let sandbox = said.sandbox.unwrap();
        assert!(sandbox.ready() && sandbox.computer_key.is_none());
        let me: Me = serde_json::from_str(r#"{"account":null,"sessionId":null}"#).unwrap();
        assert!(me.account.is_none());
    }
}
