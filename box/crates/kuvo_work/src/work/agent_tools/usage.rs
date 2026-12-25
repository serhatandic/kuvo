//! What the person used, for any agent (`plan_limits` with `days`, `account` or `session`): the
//! summary the Insights page draws, from its own route, so an agent never says another figure than
//! the page. It only reads, and names only what the asker could read with `read_conversation`.

use std::{collections::HashSet, time::Duration};

use http::Method;
use jiff::tz::TimeZone;
use kuvo_engine::BotEngine;
use kuvo_services::usage::used_words::{self, Asked, NO_SHARE, Whose};
use serde_json::{Map, Value};

use super::{Caller, Said, computers::words_of, refused, said, session_id};
use crate::work::{Work, watch::tools::{all_work_archived, under}};

const DAYS: [u64; 4] = [1, 7, 30, 90];
/// The page draws its last figures at once and the new ones as they're counted. An agent answers
/// once, so it waits a moment for the new ones.
const LOOKS: usize = 8;
const LOOK: Duration = Duration::from_secs(1);

/// Whether `args` ask what was used, not only how the limits stand.
pub(super) fn asked(args: &Map<String, Value>) -> bool {
    ["days", "account", "session"].iter().any(|field| args.get(*field).is_some_and(|given| !given.is_null()))
}

impl Work {
    async fn summary(&self, days: u64, zone: &str, narrowed: Option<(&str, &str)>) -> Result<Value, String> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("period", &days.to_string())
            .append_pair("zone", zone)
            .extend_pairs(narrowed)
            .finish();
        let asked = kuvo_store::now_ms_u64();
        let mut looks = 0;
        loop {
            let read = match self.own_route(Method::GET, format!("kuvo/agents/api/kuvo/insights/summary?{query}"), None, None).await {
                Ok(mut read) => {
                    let mut read = read["data"].take();
                    // (While agents work there's always something newer: a count made since the question is enough.)
                    if read["madeAt"].as_u64().is_some_and(|at| at >= asked) { read["settling"] = Value::Bool(false); }
                    read
                }
                Err(refusal) => return Err(words_of(refusal).await),
            };
            looks += 1;
            if looks >= LOOKS || !unsettled(&read) { return Ok(read); }
            kuvo_os::timer_fires::sleep(kuvo_os::timer_fires::Timer::UsageAnswerSettle, LOOK).await;
        }
    }

    pub(super) async fn usage_tool(&self, engine: Option<&BotEngine>, caller: Option<&Caller>, args: &Map<String, Value>) -> Said {
        let text = |field: &str| args.get(field).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let (account, session) = (text("account"), text("session"));
        if account.is_some() && session.is_some() {
            return refused("Send account or session, not both: a session's usage is said whole.");
        }
        let days = match args.get("days").filter(|days| !days.is_null()) {
            None => if session.is_some() { 90 } else { 7 },
            Some(days) => match days.as_u64().or_else(|| days.as_str()?.trim().parse().ok()).filter(|days| DAYS.contains(days)) {
                Some(days) => days,
                None => return refused("days is 1 (today), 7, 30 or 90, as the Insights page has them."),
            },
        };
        let zone = self.setup.time_zone().map(|(zone, _)| zone).filter(|zone| TimeZone::get(zone).is_ok())
            .or_else(|| TimeZone::system().iana_name().map(str::to_owned)).unwrap_or_else(|| "UTC".into());
        let everyone = self.everyone(engine).await;
        let mut readable: HashSet<String> = everyone.0.iter().map(|agent| agent.session.clone()).collect();
        if let Some(caller) = caller {
            readable.insert(caller.session.clone());
            if let Some(engine) = engine {
                let archived = all_work_archived(engine).await.unwrap_or_default();
                readable.extend(under(&caller.session, &archived).iter().filter_map(|each| each["id"].as_str().map(str::to_owned)));
            }
        }
        let bots = crate::wakes::folder::names(&self.bots);
        let reaches = |row: &Value| {
            let id = row["id"].as_str().unwrap_or_default();
            if row["kind"] == "bot" {
                bots.iter().any(|bot| bot == id) || everyone.0.iter().any(|agent| agent.bot && row["name"] == *agent.name)
            } else {
                readable.contains(id)
            }
        };
        let words = |about: Option<String>, session: bool, summary: &Value, accounts: &[(String, Option<Value>)]| {
            let asked = Asked {
                days: days as u16, about: about.as_deref(), session, now: kuvo_store::now_ms_u64(),
                zone: TimeZone::get(&zone).unwrap_or_else(|_| TimeZone::system()),
            };
            used_words::describe(summary, &asked, accounts, &reaches)
        };

        if let Some(wanted) = session {
            // (By its address or name as read_conversation takes it: one it can't read is refused there.)
            let own = caller.filter(|caller| matches!(wanted, "this" | "this session" | "this conversation") || caller.session == wanted);
            let (id, name, bot) = if let Some(caller) = own {
                (caller.session.clone(), caller.name.clone(), caller.bot.is_some())
            } else if wanted == "this" {
                return refused("Only a conversation on this computer can ask for its own usage.");
            } else {
                match self.find_agent(engine, wanted, caller.map(|caller| caller.session.as_str()), &everyone, true).await {
                    Ok((agent, _)) => (agent.session, agent.name, agent.bot),
                    Err(said) => return said,
                }
            };
            // (A bot named is all its work, as the page has it; its address is its own chat.)
            let bot = if bot && !session_id(wanted) { self.bot_counted(days, &zone, &id, &name).await } else { None };
            let narrowed = bot.as_deref().map_or(("session", id.as_str()), |bot| ("bot", bot));
            let about = if bot.is_some() { format!("{name} and its sessions") } else { format!("“{name}”") };
            return match self.summary(days, &zone, Some(narrowed)).await {
                Ok(summary) => said(format!("{}\n\n{NO_SHARE}", words(Some(about), bot.is_none(), &summary, &[]))),
                Err(why) => refused(why),
            };
        }

        let limits = self.limits.clone();
        let accounts = match limits.clone() {
            Some(limits) => tokio::task::spawn_blocking(move || limits.accounts_named()).await.unwrap_or_default(),
            None => Vec::new(),
        };
        let mut narrowed: Option<(&str, String)> = None;
        let mut about = None;
        if let Some(wanted) = account {
            let mut whose = used_words::whose(wanted, &accounts, &Value::Null);
            if whose == Whose::Nobody {
                // (A provider without limits is known by what was used on it.)
                whose = match self.summary(90, &zone, None).await {
                    Ok(summary) => used_words::whose(wanted, &accounts, &list(&summary, "providers")),
                    Err(why) => return refused(why),
                };
            }
            match whose {
                Whose::Account { id, title } => { about = Some(title); narrowed = Some(("account", id)); }
                Whose::Provider(id) => narrowed = Some(("provider", id)),
                Whose::Several(names) => return refused(format!("More than one is called that. Say which: {}.", names.join(", "))),
                Whose::Nobody => return refused(format!("No account or agent is called {wanted}, and nothing was used on one in the last 90 days. plan_limits without arguments lists the accounts.")),
            }
        }
        let summary = match self.summary(days, &zone, narrowed.as_ref().map(|(kind, id)| (*kind, id.as_str()))).await {
            Ok(summary) => summary,
            Err(why) => return refused(why),
        };
        let providers = list(&summary, "providers");
        if let Some(("provider", id)) = &narrowed {
            let used = providers.as_array().into_iter().flatten().find(|row| row["id"] == **id).and_then(|row| row["name"].as_str());
            about = Some(used.map(str::to_owned).or_else(|| {
                let title = &accounts.iter().find(|account| account.providers.contains(id))?.title;
                Some(title.split(" · ").next().unwrap_or(title).to_owned())
            }).unwrap_or_else(|| id.clone()));
        }
        // An agent on several accounts: what each used, as the page has it narrowed to one.
        let mut several: Vec<&used_words::Account> = Vec::new();
        if !matches!(narrowed, Some(("account", _))) {
            for row in providers.as_array().into_iter().flatten() {
                let its: Vec<_> = accounts.iter().filter(|account| account.providers.iter().any(|provider| row["id"] == **provider)).collect();
                if its.len() < 2 { continue; }
                for account in its {
                    if !several.iter().any(|each| each.id == account.id) { several.push(account); }
                }
            }
        }
        // (Read together, so they wait as one. An older count beside today's would mislead.)
        let read = futures_util::future::join_all(several.iter().map(|account| self.summary(days, &zone, Some(("account", &account.id))))).await;
        let mut by_account = Vec::new();
        for (account, read) in several.iter().zip(read) {
            let read = match read { Ok(read) => read, Err(why) => return refused(why) };
            match read["state"].as_str().filter(|_| !unsettled(&read)) {
                Some("ready") => by_account.push((account.title.clone(), Some(read["totals"].clone()))),
                Some("empty") => {}
                _ => by_account.push((account.title.clone(), None)),
            }
        }
        let mut told = words(about, false, &summary, &by_account);
        if let (Some((kind, id)), Some(limits)) = (narrowed, limits) {
            let ids: Vec<String> = accounts.iter().filter(|account| if kind == "account" { account.id == id } else { account.providers.contains(&id) }).map(|account| account.id.clone()).collect();
            let zone = zone.clone();
            match tokio::task::spawn_blocking(move || limits.describe_these(Some(&zone), &ids)).await {
                Ok(Some(limits)) => told.push_str(&format!("\n\n{limits}\n\n{NO_SHARE}")),
                Ok(None) => told.push_str("\n\nKuvo reads no plan limits for this agent or account, so how much is left isn't known."),
                Err(error) => return refused(error.to_string()),
            }
        } else {
            told.push_str("\n\nHow much of each account's limits is gone: plan_limits with account, or without arguments.");
        }
        said(told)
    }

    /// The bot the summary counts the conversation `session`, called `name`, under.
    async fn bot_counted(&self, days: u64, zone: &str, session: &str, name: &str) -> Option<String> {
        if let Some(bot) = self.bot_of_conversation(session) { return Some(bot.id); }
        let summary = self.summary(days, zone, None).await.ok()?;
        let bots = list(&summary, "bots");
        let bots: Vec<&Value> = bots.as_array()?.iter().filter(|row| row["kind"] == "bot").collect();
        // (By its own conversation first: one that's gone may have had the same name.)
        bots.iter().find(|row| row["sessions"].as_array().is_some_and(|own| own.iter().any(|each| each["id"] == session)))
            .or_else(|| bots.iter().find(|row| row["name"] == name))?["id"].as_str().map(str::to_owned)
    }
}

/// Whether newer figures than these are being counted.
fn unsettled(read: &Value) -> bool {
    read["state"] == "loading" || read["settling"] == true || read["updatingComputers"].as_array().is_some_and(|updating| !updating.is_empty())
}

fn list(summary: &Value, key: &str) -> Value {
    summary["lists"].as_array().into_iter().flatten().find(|list| list["key"] == key).map_or(Value::Null, |list| list["rows"].clone())
}
