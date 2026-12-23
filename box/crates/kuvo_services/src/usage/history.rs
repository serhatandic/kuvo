//! Account usage counts retained from local event observations, in UTC
//! quarter-hours. Only aggregate rows are decoded to answer a client's zone.
use super::{
    native_logs::{Kind, Observation},
    pricing::{Pricing, Rates},
    repricing,
};
#[path = "history_slots.rs"]
mod history_slots;
use jiff::{Span, Timestamp, tz::TimeZone};
use rusqlite::{Connection, params};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const DAY: i64 = 86_400_000;
const SLOT: i64 = 900_000;
#[derive(Debug)]
pub struct Priced {
    model: Option<String>,
    tokens: u64,
    cost: Option<f64>,
    unknown: bool,
    fallback: Option<String>,
}
fn named(model: Option<&str>) -> Option<&str> {
    model.map(str::trim).filter(|s| !s.is_empty())
}
/// The name Codex's price is looked up by.
fn codex_name<'a>(model: Option<&'a str>, pricing_model: Option<&'a str>) -> &'a str {
    if model == Some("codex-auto-review") {
        "codex-auto-review"
    } else {
        pricing_model.or(model).unwrap_or("")
    }
}
/// The first of a call's models that the lists have a price for.
fn listed<'a>(pricing: &Pricing, model: Option<&'a str>, pricing_model: Option<&'a str>) -> Option<(&'a str, Rates)> {
    [model, pricing_model]
        .into_iter()
        .flatten()
        .find_map(|name| pricing.resolve(name).map(|r| (name, r)))
}
/// Everything `price` takes from the lists for the calls asking for this (`repricing::CALLS`).
fn prices(asks: &str, pricing: &Pricing, fallback: Option<&str>) -> Value {
    let Some((kind, models)) = asks.find('[').map(|at| asks.split_at(at)) else {
        return Value::Null;
    };
    let models: Vec<Option<String>> = serde_json::from_str(models).unwrap_or_default();
    let model = |i: usize| models.get(i).and_then(Option::as_deref);
    let (model, pricing_model) = (named(model(0)), model(1));
    if kind == Kind::Codex.name() {
        return super::codex_pricing::prices(pricing, codex_name(model, pricing_model), fallback);
    }
    let listed = listed(pricing, model, pricing_model);
    let called = listed.as_ref().map(|(name, _)| pricing.canonical_name(name));
    json!([listed, called])
}
fn price(event: &Observation, kind: Kind, pricing: &Pricing, fallback: Option<&str>) -> Priced {
    let model = named(event.model.as_deref());
    let tokens = if kind == Kind::Codex {
        event.counts.total.unwrap_or(event.counts.processed())
    } else {
        event.counts.processed()
    };
    if kind == Kind::Codex {
        let resolution = super::codex_pricing::price(
            pricing,
            codex_name(model, event.pricing_model.as_deref()),
            event.at,
            &event.counts,
            fallback,
        );
        return Priced {
            model: model.map(str::to_owned),
            tokens,
            cost: resolution.cost,
            unknown: resolution.unknown,
            fallback: resolution.fallback,
        };
    }
    let priced = listed(pricing, model, event.pricing_model.as_deref());
    let cost = event.billed.or_else(|| {
        priced
            .as_ref()
            .map(|(_, rates)| rates.cost(&event.counts.price_tokens(), true))
    });
    let unknown = cost.is_none() && tokens > 0;
    let name = if kind == Kind::Antigravity {
        priced
            .as_ref()
            .map(|(name, _)| {
                pricing
                    .canonical_name(name)
                    .trim_end_matches("-preview")
                    .to_owned()
            })
            .or_else(|| model.map(str::to_owned))
            .or_else(|| Some("Unknown Antigravity Model".into()))
    } else {
        model
            .map(str::to_owned)
            .or_else(|| cost.map(|_| "Unattributed".into()))
    };
    Priced {
        model: name,
        tokens,
        cost,
        unknown,
        fallback: None,
    }
}
// SQLite's built-in REAL SUM uses compensated arithmetic. The old bridge
// adds each maker cost in its traversal order, so a compact SQL aggregate
// must do the same rather than change the last bit of the wire number.
struct WireSum;
impl rusqlite::functions::Aggregate<Option<f64>, Option<f64>> for WireSum {
    fn init(&self, _: &mut rusqlite::functions::Context<'_>) -> rusqlite::Result<Option<f64>> {
        Ok(None)
    }
    fn step(
        &self,
        context: &mut rusqlite::functions::Context<'_>,
        sum: &mut Option<f64>,
    ) -> rusqlite::Result<()> {
        if let Some(cost) = context.get::<Option<f64>>(0)? {
            *sum = Some(sum.map_or(cost, |sum| sum + cost));
        }
        Ok(())
    }
    fn finalize(
        &self,
        _: &mut rusqlite::functions::Context<'_>,
        sum: Option<Option<f64>>,
    ) -> rusqlite::Result<Option<f64>> {
        Ok(sum.flatten())
    }
}
pub fn schema(db: &Connection) -> rusqlite::Result<()> {
    db.create_aggregate_function(
        "kuvo_wire_sum",
        1,
        rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC,
        WireSum,
    )?;
    super::engine_codex_history::schema(db)?;
    super::engine_hosted_history::schema(db)?;
    super::cursor_history_store::schema(db)?;
    repricing::schema(db, &[repricing::CALLS, repricing::ENGINE, repricing::CURSOR])?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS native_price(source TEXT NOT NULL,position INTEGER NOT NULL,ordinal INTEGER NOT NULL,model TEXT,tokens INTEGER NOT NULL,cost REAL,unknown INTEGER NOT NULL,fallback TEXT,
          PRIMARY KEY(source,position,ordinal));
          ")?;
    history_slots::schema(db)
}
#[allow(clippy::too_many_arguments)]
pub fn put(
    db: &Connection,
    source: &str,
    position: u64,
    ordinal: u64,
    event: &Observation,
    kind: Kind,
    pricing: &Pricing,
    fallback: Option<&str>,
) -> Result<()> {
    let p = price(event, kind, pricing, fallback);
    db.execute(
        "INSERT OR REPLACE INTO native_price VALUES(?,?,?,?,?,?,?,?)",
        params![
            source,
            position,
            ordinal,
            p.model,
            p.tokens.min(i64::MAX as u64),
            p.cost,
            p.unknown,
            p.fallback
        ],
    )?;
    Ok(())
}
/// What the calls, OpenCode's calls and Cursor's uses ask for whose price in the lists isn't the
/// one they were counted with, or that were never counted. It's kept as theirs from now.
pub fn priced(db: &Connection, pricing: &Pricing, fallback: Option<&str>) -> Result<[Vec<String>; 3]> {
    Ok([
        repricing::changed(db, &repricing::CALLS, |asks| prices(asks, pricing, fallback))?,
        repricing::changed(db, &repricing::ENGINE, |model| {
            super::codex_pricing::prices(pricing, model, None)
        })?,
        repricing::changed(db, &repricing::CURSOR, |model| json!(pricing.resolve(model)))?,
    ])
}
/// Prices those again. The raw observations are kept, so no maker file is read again. How many that
/// was.
pub fn reprice(
    db: &Connection,
    pricing: &Pricing,
    fallback: Option<&str>,
    now: i64,
) -> Result<usize> {
    let since = now - 35 * DAY;
    let [calls, engine, cursor] = priced(db, pricing, fallback)?;
    let mut again = 0;
    let mut query = db.prepare(&format!(
        "SELECT source,position,ordinal,kind,body FROM native_call INDEXED BY native_call_asks WHERE {}=? AND at>=?",
        repricing::CALLS.asks
    ))?;
    for asked in calls {
        let mut rows = query.query(params![asked, since])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(0)?;
            let kind: String = row.get(3)?;
            let kind = match kind.as_str() {
                "claude" => Kind::Claude,
                "codex" => Kind::Codex,
                "grok" => Kind::Grok,
                "antigravity" => Kind::Antigravity,
                _ => continue,
            };
            let body: String = row.get(4)?;
            put(
                db,
                &source,
                row.get(1)?,
                row.get(2)?,
                &serde_json::from_str(&body)?,
                kind,
                pricing,
                fallback,
            )?;
            again += 1;
        }
    }
    for model in engine {
        again += super::engine_codex_history::reprice(db, &model, pricing, since)?;
    }
    for model in cursor {
        again += super::cursor_history_store::reprice(db, &model, pricing, since)?;
    }
    Ok(again)
}
#[derive(Default, Clone)]
struct Day {
    models: BTreeMap<String, (u64, f64)>,
    unknown: BTreeSet<String>,
    fallback: BTreeSet<String>,
}
type Days = BTreeMap<String, Day>;
#[derive(Serialize)]
struct Model<'a> {
    model: &'a str,
    tokens: u64,
    cost: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    family: Option<&'a str>,
}
#[derive(Serialize)]
struct WireDay<'a> {
    date: &'a str,
    tokens: u64,
    cost: f64,
    models: Vec<Model<'a>>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    unknown: &'a BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    fallback: &'a BTreeSet<String>,
}
fn days<'a>(days: &'a Days, cursor: Option<&'a Pricing>) -> Vec<WireDay<'a>> {
    days.iter()
        .rev()
        .map(|(date, day)| {
            let models = day
                .models
                .iter()
                .map(|(model, (tokens, cost))| Model {
                    model,
                    tokens: *tokens,
                    cost: *cost,
                    family: cursor.and_then(|pricing| {
                        let canonical = pricing.canonical_name(model);
                        let family = canonical
                            .strip_suffix("-fast")
                            .filter(|s| !s.is_empty())
                            .unwrap_or(canonical);
                        (family != model).then_some(family)
                    }),
                })
                .collect::<Vec<_>>();
            WireDay {
                date,
                tokens: models.iter().map(|m| m.tokens).sum(),
                cost: models.iter().fold(0.0, |sum, m| sum + m.cost),
                models,
                unknown: &day.unknown,
                fallback: &day.fallback,
            }
        })
        .collect()
}
#[derive(Clone, Default, Debug)]
pub struct Slots {
    pub used: BTreeMap<i64, BTreeMap<String, (u64, f64)>>,
    order: Vec<i64>,
    pub unknown: BTreeMap<i64, BTreeSet<String>>,
    pub fallback: BTreeMap<i64, BTreeSet<String>>,
}
impl Slots {
    pub fn add(&mut self, slot: i64, model: String, tokens: u64, cost: f64) {
        if !self.used.contains_key(&slot) {
            self.order.push(slot);
        }
        let entry = self.used.entry(slot).or_default().entry(model).or_default();
        entry.0 = entry.0.saturating_add(tokens);
        entry.1 += cost;
    }
    pub fn merge(&mut self, other: &Self) {
        for slot in &other.order {
            let Some(models) = other.used.get(slot) else {
                continue;
            };
            for (model, (tokens, cost)) in models {
                self.add(*slot, model.clone(), *tokens, *cost);
            }
        }
        for (slot, models) in &other.unknown {
            self.unknown
                .entry(*slot)
                .or_default()
                .extend(models.iter().cloned());
        }
        for (slot, models) in &other.fallback {
            self.fallback
                .entry(*slot)
                .or_default()
                .extend(models.iter().cloned());
        }
    }
    fn days(&self, now: i64, zone: &TimeZone) -> Result<Days> {
        let today = Timestamp::from_millisecond(now)?
            .to_zoned(zone.clone())
            .date();
        let earliest = today.checked_sub(Span::new().days(30))?;
        let date = |slot: i64| -> Option<String> {
            let day = Timestamp::from_millisecond(slot)
                .ok()?
                .to_zoned(zone.clone())
                .date();
            (day >= earliest && day <= today).then(|| day.to_string())
        };
        let mut days = Days::new();
        for at in &self.order {
            let Some(models) = self.used.get(at) else {
                continue;
            };
            let Some(date) = date(*at) else {
                continue;
            };
            let day = days.entry(date).or_default();
            for (model, (tokens, cost)) in models {
                let row = day.models.entry(model.clone()).or_default();
                row.0 = row.0.saturating_add(*tokens);
                row.1 += cost;
            }
        }
        for (at, models) in &self.unknown {
            if let Some(date) = date(*at) {
                days.entry(date)
                    .or_default()
                    .unknown
                    .extend(models.iter().cloned());
            }
        }
        for (at, models) in &self.fallback {
            if let Some(date) = date(*at) {
                days.entry(date)
                    .or_default()
                    .fallback
                    .extend(models.iter().cloned());
            }
        }
        Ok(days)
    }
}
#[derive(Clone, Debug)]
pub struct Account {
    pub provider: String,
    pub service: String,
    pub agent: Option<String>,
    pub account: Option<String>,
    pub label: Option<String>,
    pub identity: Option<String>,
    pub scanned: Option<i64>,
    pub places: Vec<String>,
    pub billed: bool,
    pub wide: bool,
    pub cut: bool,
    pub slots: Slots,
}
const SERVICES: [(&str, &str); 6] = [
    ("claude", "Claude"),
    ("codex", "Codex"),
    ("grok", "Grok"),
    ("opencode", "OpenCode"),
    ("cursor", "Grok Build"),
    ("antigravity", "Antigravity"),
];
pub fn own(
    db: &Connection,
    now: i64,
    identities: &BTreeMap<String, String>,
) -> Result<Vec<Account>> {
    let mut records = BTreeMap::<String, Slots>::new();
    let cutoff = now - 35 * DAY;
    history_slots::refresh(db, cutoff)?;
    let query = history_slots::query();
    let mut statement = db.prepare(&query)?;
    let mut rows = statement.query(params![cutoff / SLOT, cutoff, history_slots::bounds(cutoff / SLOT).1])?;
    while let Some(row) = rows.next()? {
        let provider: String = row.get(0)?;
        let at: i64 = row.get(1)?;
        let model: Option<String> = row.get(2)?;
        let Some(model) = model else {
            continue;
        };
        let slots = records.entry(provider).or_default();
        let tokens: u64 = row.get(3)?;
        let cost: Option<f64> = row.get(4)?;
        if let Some(cost) = cost {
            slots.add(at, model.clone(), tokens, cost);
        }
        if row.get::<_, bool>(5)? {
            slots.unknown.entry(at).or_default().insert(model);
        }
        if let Some(fallback) = row.get::<_, Option<String>>(6)? {
            slots.fallback.entry(at).or_default().insert(fallback);
        }
    }
    let mut query=db.prepare("SELECT provider,kind,MAX(label),MAX(scanned),GROUP_CONCAT(place) FROM native_root GROUP BY provider,kind ORDER BY kind,provider")?;
    let mut sources = query.query([])?;
    let mut out = vec![];
    while let Some(row) = sources.next()? {
        let provider: String = row.get(0)?;
        let kind: String = row.get(1)?;
        let account = provider
            .split_once('@')
            .map(|(_, id)| id)
            .unwrap_or("default")
            .to_owned();
        let slots = records.remove(&provider).unwrap_or_default();
        let places: Option<String> = row.get(4)?;
        out.push(Account {
            identity: identities.get(&provider).cloned(),
            provider,
            service: kind.clone(),
            agent: Some(kind),
            account: Some(account),
            label: row.get(2)?,
            scanned: row.get(3)?,
            places: places
                .map(|s| s.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
            billed: false,
            wide: false,
            cut: false,
            slots,
        });
    }
    out.extend(super::engine_hosted_history::own(db, now, identities)?);
    if let Some(account) = super::engine_codex_history::account(db, now, identities)? {
        out.push(account);
    }
    out.extend(super::cursor_history_store::own(db, now)?);
    // The wire order follows the bridge's source roster, not SQLite's
    // alphabetical kind order. Default sign-ins precede their added accounts.
    out.sort_by_key(|row| match row.service.as_str() {
        "claude" => 0,
        "codex" if row.agent.is_some() => 1,
        "grok" => 2,
        "codex" => 3,
        "opencode" if row.provider == "opencode-go" => 4,
        "opencode" => 5,
        "cursor" => 6,
        "antigravity" => 7,
        _ => 8,
    });
    Ok(out)
}
pub struct Computer {
    pub key: String,
    pub name: String,
    pub here: bool,
    pub away: bool,
    pub accounts: Vec<Account>,
}
pub fn view(
    computers: Vec<Computer>,
    now: i64,
    zone: TimeZone,
    pricing: &Pricing,
    fallback: Option<&str>,
    chosen: bool,
) -> Result<Value> {
    let mut groups = BTreeMap::<String, Vec<(&Computer, &Account, bool)>>::new();
    let mut order = vec![];
    let mut places = BTreeSet::new();
    let mut scanned = None;
    for computer in &computers {
        for account in &computer.accounts {
            if computer.here {
                scanned = scanned.max(account.scanned);
            }
            let same = account.places.iter().any(|p| places.contains(p));
            if !same {
                places.extend(account.places.iter().cloned());
            }
            let id = account
                .identity
                .as_ref()
                .map(|id| format!("{}#{id}", account.service))
                .unwrap_or_else(|| format!("{}/{}", computer.key, account.provider));
            if !groups.contains_key(&id) {
                order.push(id.clone());
            }
            groups
                .entry(id)
                .or_default()
                .push((computer, account, same));
        }
    }
    let mut totals = BTreeMap::<String, Slots>::new();
    let mut partial = BTreeMap::<String, (bool, bool)>::new();
    let mut rows = vec![];
    for id in order {
        let members = &groups[&id];
        let base = members
            .iter()
            .find(|(_, a, _)| a.agent.is_some())
            .unwrap_or(&members[0])
            .1;
        let label = members.iter().find_map(|(_, a, _)| a.label.as_ref());
        let scanned = members.iter().filter_map(|(_, a, _)| a.scanned).max();
        let wide = members.iter().any(|(_, a, _)| a.wide);
        let mut counted = members
            .iter()
            .filter(|(_, _, same)| !*same)
            .collect::<Vec<_>>();
        if wide {
            counted = counted
                .into_iter()
                .rev()
                .max_by_key(|(_, a, _)| a.scanned)
                .into_iter()
                .collect();
        }
        let mut slots = Slots::default();
        let mut away = false;
        let mut cut = false;
        for (computer, account, _) in counted {
            slots.merge(&account.slots);
            away |= computer.away;
            cut |= account.cut;
        }
        totals
            .entry(base.service.clone())
            .or_default()
            .merge(&slots);
        if away || cut {
            let flags = partial.entry(base.service.clone()).or_default();
            flags.0 |= away;
            flags.1 |= cut;
        }
        let boxes = members
            .iter()
            .map(|(c, a, same)| {
                let mut value = json!({"key":c.key,"name":c.name,"provider":a.provider});
                for (name, field) in [
                    ("agent", a.agent.as_ref()),
                    ("account", a.account.as_ref()),
                    ("label", a.label.as_ref()),
                ] {
                    if let Some(field) = field {
                        value[name] = json!(field);
                    }
                }
                if let Some(at) = a.scanned {
                    value["scanned"] = json!(at);
                }
                if c.here {
                    value["here"] = json!(true);
                }
                if c.away {
                    value["away"] = json!(true);
                }
                if *same {
                    value["same"] = json!(true);
                }
                value
            })
            .collect::<Vec<_>>();
        let day = slots.days(now, &zone)?;
        let mut row = json!({"id":id,"service":base.service,"provider":base.provider,"boxes":boxes,"days":days(&day,(base.service=="cursor").then_some(pricing))});
        for (name, field) in [
            ("agent", base.agent.as_ref()),
            ("account", base.account.as_ref()),
            ("label", label),
            ("identity", base.identity.as_ref()),
        ] {
            if let Some(field) = field {
                row[name] = json!(field);
            }
        }
        if let Some(at) = scanned {
            row["scanned"] = json!(at);
        }
        if cut {
            row["cut"] = json!(true);
        }
        if wide {
            row["accountWide"] = json!(true);
        }
        if members.iter().all(|(c, _, _)| c.away) {
            row["away"] = json!(true);
        }
        if members.iter().all(|(_, a, _)| a.billed) {
            row["estimated"] = json!(false);
        }
        rows.push(row);
    }
    let mut service_totals = BTreeMap::new();
    for (service, slots) in totals {
        let cursor = (service == "cursor").then_some(pricing);
        service_totals.insert(service, json!(days(&slots.days(now, &zone)?, cursor)));
    }
    let mut titles: BTreeMap<_, _> = SERVICES.into_iter().map(|(id, title)| (id.to_owned(), title.to_owned())).collect();
    for service in service_totals.keys() {
        titles.entry(service.clone()).or_insert_with(|| crate::account_names::spend_title(service));
    }
    let mut data = json!({"zone":zone.iana_name().unwrap_or("UTC"),"services":SERVICES.map(|(id,_)|id),"serviceTitles":titles,
        "rows":rows,"totals":service_totals,"pricing":{"codex":{"fallback":fallback,"chosen":chosen,"choices":pricing.fallback_choices("codex")}}});
    if let Some(at) = scanned {
        data["scanned"] = json!(at);
    }
    if !partial.is_empty() {
        data["partial"] = json!(
            partial
                .into_iter()
                .map(|(service, (away, cut))| {
                    let mut v = json!({});
                    if away {
                        v["away"] = json!(true);
                    }
                    if cut {
                        v["cut"] = json!(true);
                    }
                    (service, v)
                })
                .collect::<BTreeMap<_, _>>()
        );
    }
    Ok(json!({"data":data}))
}
