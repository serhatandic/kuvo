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
    /// Off sale only because sales are paused (not full), though others are on sale to the account
    /// (a grant's): not on sale yet, not sold out.
    #[serde(default)]
    pub paused: bool,
    /// The most of it one rent takes now: the account's room, and a grant's (none from a box before).
    #[serde(default)]
    pub most: Option<u32>,
    /// How Plans says it, as the box words it (none from a box before counts).
    #[serde(default)]
    pub shown: Option<PlanShown>,
}

/// A plan as Plans says it, worded by the box.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanShown {
    pub monthly: Billed,
    pub yearly: Billed,
    /// Its specs as rows, only those the service gives.
    #[serde(default)]
    pub specs: Vec<Spec>,
    /// Its size in one line ("4 CPUs · 8 GB memory · 80 GB disk").
    #[serde(default)]
    pub size: Option<String>,
}

impl PlanShown {
    pub fn billed(&self, billing: Billing) -> &Billed {
        match billing {
            Billing::Monthly => &self.monthly,
            Billing::Yearly => &self.yearly,
        }
    }
}

/// A plan's price for one billing, as the box words it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Billed {
    /// "$49".
    pub price: String,
    /// "/ month per sandbox".
    pub per: String,
    /// The line under it ("Billed monthly, cancel anytime").
    pub under: String,
    /// Its buy button's label for one, two… of it.
    #[serde(default)]
    pub buy: Vec<String>,
    /// What one, two… of it cost ("$98 a month").
    #[serde(default)]
    pub totals: Vec<String>,
    /// Compact totals beside the stepper. Earlier boxes give only checkout totals.
    #[serde(default)]
    pub short_totals: Vec<String>,
}

impl Billed {
    /// Use the box's label for the selected quantity.
    pub fn buy_label(&self, count: u32) -> String {
        if let Some(label) = count.checked_sub(1).and_then(|i| self.buy.get(i as usize)).filter(|s| !s.starts_with("Get ")) {
            return label.clone();
        }
        // COMPAT(2027-03-11): earlier boxes name the plan on the button or omit labels.
        match self.short_total(count) {
            Some(total) if count > 1 => format!("Add {count} · {total}"),
            _ => "Add".into(),
        }
    }

    pub fn short_total(&self, count: u32) -> Option<&str> {
        self.short_totals.get((count as usize).checked_sub(1)?).map(String::as_str).or_else(|| self.total(count))
    }

    /// What `count` of it cost.
    pub fn total(&self, count: u32) -> Option<&str> {
        self.totals.get((count as usize).checked_sub(1)?).map(String::as_str)
    }
}

/// One spec of a plan: what it is, how much.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Spec {
    pub label: String,
    pub value: String,
}

/// The work licence as Plans says it, worded by the box.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LicenceShown {
    pub name: String,
    /// "$9 a month".
    pub monthly: String,
    pub yearly: String,
    /// "$9/mo".
    pub monthly_short: String,
    pub yearly_short: String,
}

impl LicenceShown {
    pub fn price(&self, billing: Billing) -> &str {
        match billing {
            Billing::Monthly => &self.monthly,
            Billing::Yearly => &self.yearly,
        }
    }

    pub fn short(&self, billing: Billing) -> &str {
        match billing {
            Billing::Monthly => &self.monthly_short,
            Billing::Yearly => &self.yearly_short,
        }
    }
}

/// The work licence on its own: its price, and whether it can be picked now.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct LicenceOffer {
    #[serde(flatten)]
    pub price: Price,
    /// Whether it can be bought now (none from a box or service before #5586: while sales are open).
    #[serde(default)]
    pub available: Option<bool>,
    /// The same, said apart from `sales` (none from a box or service before the licence had its own switch).
    #[serde(default, rename = "onSale")]
    pub on_sale: Option<bool>,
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
    /// `open` or `paused`: whether sandboxes are on sale.
    #[serde(default)]
    pub sales: String,
    #[serde(default)]
    pub plans: Vec<PlanOffer>,
    #[serde(default)]
    pub licence: LicenceOffer,
    #[serde(default)]
    pub sandbox_limit: Option<u32>,
    /// The licence as Plans says it (none from a box before counts).
    #[serde(default)]
    pub licence_shown: Option<LicenceShown>,
    /// The lowest price on sale ("$19 a month").
    #[serde(default)]
    pub from: Option<String>,
    /// The year's saving ("2 months free").
    #[serde(default)]
    pub saving: Option<String>,
    /// How many more sandboxes the account can rent now, as the box counts them (none while it
    /// doesn't know what the account has).
    #[serde(default)]
    pub room: Option<u32>,
}

impl Availability {
    pub fn plan(&self, id: &str) -> Option<&PlanOffer> {
        self.plans.iter().find(|plan| plan.id == id)
    }

    /// Whether sandboxes are on sale. The licence says so itself.
    pub fn open(&self) -> bool {
        self.sales == "open"
    }

    /// COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
    /// Whether the licence on its own can be bought now, as the box says, whatever `sales` says of
    /// sandboxes. (An older box or service sells it only while sales are open.)
    pub fn licence_available(&self) -> bool {
        self.licence.on_sale.unwrap_or_else(|| self.open() && self.licence.available.unwrap_or(true))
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
    /// Paid already (a grant): nothing to pay in the browser.
    pub paid: bool,
    /// How its spot stands (none for the licence, or from a box or service before reservations).
    pub reservation: Option<Reservation>,
}

/// Whether a sandbox's checkout still keeps its spot. It can be paid in every one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Spot {
    Held,
    Ended,
    /// This checkout never kept one.
    None,
}

/// A sandbox checkout's spot, as the account service says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reservation {
    pub state: Spot,
    /// While held: the time left by the service's clock, never this computer's date.
    #[serde(default)]
    pub seconds_left: Option<u32>,
    /// Whether what's being bought still fits.
    pub room: bool,
}

/// A checkout as it was just read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
pub struct CheckoutRead {
    pub state: CheckoutState,
    #[serde(default)]
    pub reservation: Option<Reservation>,
    /// Paid, and an account's first purchase: whoever made it may be asked how they heard about Kuvo.
    #[serde(default, rename = "askHeard")]
    pub ask_heard: bool,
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
    /// On a subscription's: cancelled by itself while the others it bills go on, when it stops (ISO).
    #[serde(default)]
    pub ends_at: Option<String>,
    /// On a computer's row: its subscription, renewal date (ISO) and billing status.
    #[serde(default)]
    pub subscription_id: Option<String>,
    #[serde(default)]
    pub renews: Option<String>,
    #[serde(default)]
    pub status: Option<String>,
    /// What its box says for a client to draw (PROTOCOL.md, "Rented computers"): on standby (stopped
    /// while idle, available all the same); its line under its name; an ended plan's banner; its
    /// export to a file; a granted plan's billing line.
    #[serde(default)]
    pub standby: Option<Standby>,
    /// The bots' face and subtitle while the sandbox sleeps or wakes.
    #[serde(default)]
    pub bot_status: Option<RentalBotStatus>,
    #[serde(default)]
    pub line: Option<RentalLine>,
    #[serde(default)]
    pub banner: Option<Banner>,
    /// Its plan ended, so its page has only its plan ([`Rental::only_its_plan`]).
    #[serde(default)]
    pub plan_only: bool,
    /// Its files are being saved, to be exported once they are.
    #[serde(default)]
    pub saving_files: bool,
    #[serde(default)]
    pub export: Option<Export>,
    #[serde(default)]
    pub grant: Option<Grant>,
    /// On a subscription's: its cost and renewal.
    #[serde(default)]
    pub paid: Option<Paid>,
    /// Its plan as its page says it (price, renewal), what needs doing about it, cancelling it and
    /// its size, as its box words them.
    #[serde(default)]
    pub plan_line: Option<Grant>,
    #[serde(default)]
    pub notice: Option<RentalNotice>,
    #[serde(default)]
    pub cancel: Option<RentalCancel>,
    #[serde(default)]
    pub size: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct RentalBotStatus {
    pub asleep: bool,
    pub words: String,
}

/// What needs doing about a rented computer: its title and words, and the label of the billing
/// action that does it, where one does.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RentalNotice {
    pub title: String,
    #[serde(default)]
    pub words: String,
    #[serde(default)]
    pub billing_label: Option<String>,
}

/// Cancelling a rented computer: its row's heading and line, its button's label, and the question
/// that confirms it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RentalCancel {
    pub label: String,
    pub title: String,
    pub message: String,
    #[serde(default)]
    pub heading: String,
    #[serde(default)]
    pub line: String,
    /// Others its subscription bills go on: only this one is cancelled ([`BoxClient::cancel_sandbox`]).
    #[serde(default)]
    pub only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Standby {
    pub words: String,
}

/// A rented computer's line under its name, `urgent` in its last days.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct RentalLine {
    pub words: String,
    /// Its words where there's little room beside the name (the sidebar).
    #[serde(default)]
    pub short: Option<String>,
    #[serde(default)]
    pub tone: String,
}

impl RentalLine {
    pub fn urgent(&self) -> bool {
        self.tone == "urgent"
    }
}

/// An ended plan: until when everything on it is kept (with `words` under that, over a
/// conversation); the file name its export is saved under; Export Data where it can be exported
/// here (else why not); Resubscribe where it can be taken again; its computer's page.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Banner {
    pub title: String,
    #[serde(default)]
    pub words: Option<String>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub export_label: Option<String>,
    #[serde(default)]
    pub export_note: Option<String>,
    #[serde(default)]
    pub resubscribe_label: Option<String>,
    /// Update Payment where its subscription is unpaid or paused: paying it brings it back.
    #[serde(default)]
    pub billing_label: Option<String>,
    /// Said under its computer's name on its page, in red: only its last days.
    #[serde(default)]
    pub heading: Option<String>,
    /// Its computer's page, as its box says it ([`Banner::page`]).
    #[serde(default, rename = "page")]
    said_page: Option<EndedPage>,
}

/// The page of a computer whose plan ended: its line under its name, the bots asleep on it (none
/// where none are known), what's kept and until when, its one strong button, its export or why
/// there's none here.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct EndedPage {
    pub line: RentalLine,
    pub title: String,
    pub words: String,
    #[serde(default)]
    pub bots: Vec<SleepingBot>,
    /// How many there are in all: `bots` has the first few.
    #[serde(default, rename = "botCount")]
    pub bot_count: Option<usize>,
    #[serde(default)]
    pub button: Option<EndedButton>,
    #[serde(default)]
    pub export: Option<EndedExport>,
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct SleepingBot {
    pub id: String,
    pub name: String,
    /// None: its box has none for it.
    #[serde(default)]
    pub look: Option<crate::areas::Look>,
}

/// The page's strong button, what it does, and whether it can be pressed yet.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EndedButton {
    pub label: String,
    pub does: EndedDoes,
    pub ready: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EndedDoes {
    /// Plans, paying to bring that same sandbox back.
    Resubscribe,
    /// The billing page, to pay what's due.
    Billing,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct EndedExport {
    pub label: String,
    pub ready: bool,
}

impl Banner {
    /// Its computer's page. A box from before it said one gives the same facts in the words it has.
    pub fn page(&self) -> EndedPage {
        // COMPAT(2027-03-29): a box from before `banner.page`.
        self.said_page.clone().unwrap_or_else(|| {
            let button = |label: &Option<String>, does| label.clone().map(|label| EndedButton { label, does, ready: true });
            EndedPage {
                line: RentalLine { words: self.heading.clone().unwrap_or_default(), short: None, tone: if self.heading.is_some() { "urgent" } else { "quiet" }.into() },
                title: self.title.clone(),
                button: button(&self.resubscribe_label, EndedDoes::Resubscribe).or_else(|| button(&self.billing_label, EndedDoes::Billing)),
                export: self.export_label.clone().map(|label| EndedExport { label, ready: true }),
                note: self.export_note.clone(),
                ..EndedPage::default()
            }
        })
    }
}

/// An export to a file: `exporting`, `verifying`, `saved` or `failed`, in its box's words, with
/// the labels of what can be done with it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Export {
    pub state: String,
    pub words: String,
    #[serde(default)]
    pub short: String,
    #[serde(default)]
    pub done_bytes: u64,
    #[serde(default)]
    pub total_bytes: Option<u64>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub cancel_label: Option<String>,
    #[serde(default)]
    pub retry_label: Option<String>,
    #[serde(default)]
    pub reveal_label: Option<String>,
}

impl Export {
    /// How far it's got, 0 to 1, while it streams.
    pub fn fraction(&self) -> Option<f32> {
        let total = self.total_bytes.filter(|total| *total > 0)?;
        Some((self.done_bytes as f64 / total as f64).clamp(0.0, 1.0) as f32)
    }
}

/// A granted plan: its one plain line, in place of renewal, Change and Cancel.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct Grant {
    pub title: String,
    pub words: String,
}

impl Rental {
    /// Still being made, or made and not yet joined.
    pub fn getting_ready(&self) -> bool {
        self.state == "starting"
    }

    pub fn ready(&self) -> bool {
        matches!(self.state.as_str(), "ready" | "live")
    }

    /// Whether nothing is left of it but its plan: it ended. (A box from before it said so shows by
    /// its banner.)
    pub fn only_its_plan(&self) -> bool {
        self.plan_only || self.state == "ended" && self.banner.is_some()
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
    /// Its first sandbox (a service before several per checkout: its only one).
    #[serde(default)]
    pub sandbox: Option<Rental>,
    /// Every sandbox it bills: one checkout can buy several (none from a service before that).
    #[serde(default)]
    pub sandboxes: Vec<Rental>,
    /// Which plans it can change to now: `room`, or why not (`sold_out`, `sales_paused`). None from
    /// a service that doesn't say.
    #[serde(default)]
    pub changes: Option<std::collections::HashMap<String, String>>,
    /// An admin's grant: managed outside billing, nothing to renew, change or cancel.
    #[serde(default)]
    pub granted: bool,
    /// The licence's cost and renewal, as its box says them.
    #[serde(default)]
    pub paid: Option<Paid>,
}

/// What something paid for says under its name, and what can be done about it, as its box says it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Paid {
    pub words: String,
    /// Something needs doing about it.
    pub warning: bool,
    /// The button that opens the billing page for it ("Fix Payment").
    pub billing_label: Option<String>,
    pub cancel: Option<RentalCancel>,
    /// Its plan ended, and it's still kept: said among what you pay for all the same.
    pub ended: bool,
}

impl Subscription {
    /// Every sandbox it bills, as the service lists them (else its one).
    pub fn rentals(&self) -> impl Iterator<Item = &Rental> {
        let listed = !self.sandboxes.is_empty();
        self.sandboxes.iter().chain(self.sandbox.iter().filter(move |_| !listed))
    }

    /// Those that go on at its renewal: a change of plan is for all of them.
    pub fn renewing(&self) -> impl Iterator<Item = &Rental> {
        self.rentals().filter(|sandbox| sandbox.state != "ended" && sandbox.ends_at.is_none())
    }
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

/// A plan-ended rental's export to a file this app's user picked (`rental.export.file`).
pub const EXPORT_FILE: &str = "rental.export.file";

impl BoxClient {
    /// Streams rental `id`'s export into `into` as its box sends it (every chunk checked there, the
    /// archive's end last); `hold` gets what stops it. How many bytes came.
    pub fn export_rental(&self, id: &str, folder: &std::path::Path, into: &mut dyn std::io::Write, hold: &dyn Fn(crate::transport::Closer) -> bool) -> Result<u64> {
        let free = kuvo_os::platform::available_space(folder).map_err(|error| Error::Unreachable(error.to_string()))?;
        let request = Request::get(format!("kuvo/account/rentals/{}/export/file", crate::paths::segment(id)))
            .header("x-kuvo-export-space", free.to_string());
        let mut stream = self.open(&request, hold)?;
        if !(200..300).contains(&stream.status) {
            let mut body = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::Read::take(&mut stream.reader, 64 * 1024), &mut body);
            return Err(Error::Refused(crate::error::Refusal::from_answer(stream.status, &body)));
        }
        std::io::copy(&mut stream.reader, into).map_err(|error| Error::Unreachable(error.to_string()))
    }

    /// Tells rental `id`'s box the export was saved whole (`bytes` of it, synced, at `path`): its
    /// box checks that's all it sent, every chunk verified, and says how it stands.
    pub fn export_saved(&self, id: &str, bytes: u64, path: &str) -> Result<Export> {
        self.value(&Request::post(format!("kuvo/account/rentals/{}/export/saved", crate::paths::segment(id)), json!({ "bytes": bytes, "path": path })))
    }

    /// Cancels rental `id`'s export, or forgets one that ended.
    pub fn cancel_export(&self, id: &str) -> Result<()> {
        self.nothing(&Request::delete(format!("kuvo/account/rentals/{}/export", crate::paths::segment(id))))
    }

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

    /// Holds `count` sandboxes of `plan` and opens their one checkout, or brings the ended sandbox
    /// `resubscribe` back. One is sent as no count, so a box from before counts still takes it.
    pub fn hold(&self, plan: &str, billing: Billing, count: u32, resubscribe: Option<&str>) -> Result<Checkout> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            id: String,
            checkout_url: String,
            #[serde(default)]
            state: Option<CheckoutState>,
            #[serde(default)]
            reservation: Option<Reservation>,
        }
        let mut body = json!({ "plan": plan, "billing": billing.id() });
        if count > 1 {
            body["count"] = json!(count);
        }
        // (An ended sandbox brought back, with its machine and data, instead of a new one.)
        if let Some(sandbox) = resubscribe {
            body["resubscribe"] = json!(sandbox);
        }
        let answer: Answer = self.value(&Request::post("kuvo/account/holds", body))?;
        Ok(Checkout { id: answer.id, url: answer.checkout_url, paid: answer.state == Some(CheckoutState::Paid), reservation: answer.reservation })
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
        Ok(Checkout { id: answer.request_id, url: answer.checkout_url, paid: false, reservation: None })
    }

    pub fn checkout_state(&self, id: &str) -> Result<CheckoutRead> {
        self.get(&format!("kuvo/account/holds/{id}"))
    }

    /// How whoever paid checkout `id` heard about Kuvo: one of the account service's answers, and
    /// the `words` they typed for another. The box sends it on by itself.
    pub fn heard(&self, id: &str, answer: &str, words: Option<&str>) -> Result<()> {
        let mut body = json!({ "answer": answer });
        if let Some(words) = words {
            body["words"] = json!(words);
        }
        self.nothing(&Request::post(format!("kuvo/account/holds/{id}/heard"), body))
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

    /// Changes a subscription: a sandbox's plan and billing, or (no plan) the licence's billing. It's for
    /// all `sandboxes` billed with it, as whoever asked was shown.
    pub fn change_subscription(&self, id: &str, plan: Option<&str>, billing: Billing, sandboxes: &[String]) -> Result<Subscription> {
        let mut body = json!({ "billing": billing.id() });
        // (Only where it's several: an older main computer refuses what it doesn't know.)
        if sandboxes.len() > 1 {
            body["sandboxes"] = json!(sandboxes);
        }
        if let Some(plan) = plan {
            body["plan"] = plan.into();
        }
        self.value(&Request::post(format!("kuvo/account/subscriptions/{id}/change"), body))
    }

    /// Cancels at the end of what's paid for.
    pub fn cancel_subscription(&self, id: &str) -> Result<Subscription> {
        self.value(&Request::post(format!("kuvo/account/subscriptions/{id}/cancel"), json!({})))
    }

    /// Cancels only `sandbox` at the end of what's paid for: the others its subscription bills go on.
    pub fn cancel_sandbox(&self, id: &str, sandbox: &str) -> Result<Subscription> {
        self.value(&Request::post(format!("kuvo/account/subscriptions/{id}/sandboxes/{sandbox}/cancel"), json!({})))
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
    fn plan_totals_follow_the_count_with_or_without_compact_prices() {
        let mut price: Billed = serde_json::from_value(serde_json::json!({
            "price": "", "per": "", "under": "", "buy": ["p1", "p2"], "totals": ["t1", "t2"]
        })).unwrap();
        assert_eq!(price.buy_label(1), "p1");
        assert_eq!(price.buy_label(2), "p2");
        price.buy = vec!["Get Medium".into(), "Get 2 Medium · $98/mo".into()];
        assert_eq!(price.buy_label(1), "Add");
        assert_eq!(price.buy_label(2), "Add 2 · t2");
        price.buy.clear();
        assert_eq!(price.short_total(2), price.total(2));
        price.short_totals = vec!["s1".into(), "s2".into()];
        assert_eq!(price.buy_label(2), "Add 2 · s2");
        assert_eq!(price.short_total(1), Some("s1"));
        assert_eq!(price.short_total(2), Some("s2"));
        assert!(price.short_total(0).is_none() && price.short_total(3).is_none());
    }

    #[test]
    fn availability_reads_the_box_s_prices_and_sizes() {
        let said: Availability = serde_json::from_str(r#"{"sales":"open","sandboxLimit":3,"plans":[{"id":"pro","name":"Medium","units":2,"currency":"USD","monthlyCents":4900,"yearlyCents":49000,"available":true,"includesLicence":true,"cpus":4,"memoryGb":8,"diskGb":80}],"licence":{"name":"Work Licence","currency":"USD","monthlyCents":1200,"yearlyCents":12000}}"#).unwrap();
        let pro = said.plan("pro").unwrap();
        assert_eq!((pro.price.name.as_str(), pro.price.cents(Billing::Yearly), pro.includes_licence, pro.cpus), ("Medium", 49000, true, Some(4)));
        assert_eq!(said.licence.cents(Billing::Monthly), 1200);
        assert!(said.open());
        // (A box or service before launch prices went still marks them: nothing reads it.)
        let older: Availability = serde_json::from_str(r#"{"sales":"paused","plans":[{"id":"starter","name":"Small","monthlyCents":1900,"yearlyCents":19000,"available":false,"includesLicence":false,"launchPrice":true}],"licence":{"name":"Work licence","monthlyCents":1200,"yearlyCents":12000,"launchPrice":true}}"#).unwrap();
        assert!(!older.open() && !older.plan("starter").unwrap().includes_licence);
    }

    #[test]
    fn a_subscription_billing_several_lists_each_and_one_from_before_lists_its_one() {
        let several: Subscription = serde_json::from_str(r#"{"id":"sub_1","kind":"sandbox","status":"active","billing":"monthly","periodEnd":null,"sandbox":{"id":"sb_1","plan":"pro","state":"ready"},"sandboxes":[{"id":"sb_1","plan":"pro","state":"ready"},{"id":"sb_2","plan":"pro","state":"starting"}]}"#).unwrap();
        assert_eq!(several.rentals().map(|rental| rental.id.as_str()).collect::<Vec<_>>(), ["sb_1", "sb_2"]);
        let before: Subscription = serde_json::from_str(r#"{"id":"sub_2","kind":"sandbox","status":"active","billing":"monthly","periodEnd":null,"sandbox":{"id":"sb_3","plan":"pro","state":"ready"}}"#).unwrap();
        assert_eq!(before.rentals().map(|rental| rental.id.as_str()).collect::<Vec<_>>(), ["sb_3"]);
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
