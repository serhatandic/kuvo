//! What was used, in words for an agent the person asks (`plan_limits` with `days`, `account` or
//! `session`). Every figure is one of the summary the Insights page draws (`insights/summary`), said
//! as the page says it: nothing is counted here.
use std::fmt::Write as _;

use jiff::{Timestamp, tz::TimeZone};
use serde_json::Value;

/// How many of a list are said on their own.
const MOST: usize = 10;
/// How many of a bot's sessions are said under it.
const UNDER: usize = 3;

/// An account Usage reads, and what an agent may call it.
#[derive(Clone, Debug)]
pub struct Account {
    pub id: String,
    /// Whose usage the page counts it under ("claude", "github-copilot"): its own first, and any
    /// other it's signed in to with the same subscription.
    pub providers: Vec<String>,
    pub title: String,
    names: Vec<String>,
}

pub(super) fn accounts(rows: &Value) -> Vec<Account> {
    let text = |value: &Value| value.as_str().filter(|text| !text.is_empty()).map(str::to_owned);
    rows.as_array().into_iter().flatten().filter_map(|row| {
        let id = text(&row["id"])?;
        let service = text(&row["service"]).unwrap_or_default();
        let agent = text(&row["agent"]);
        let named = super::plan_tool_words::title(&service, agent.as_deref()).to_owned();
        let title = text(&row["title"]).unwrap_or_else(|| match text(&row["label"]).or_else(|| text(&row["plan"])) {
            Some(more) => format!("{named} · {more}"),
            None => named.clone(),
        });
        let slots = std::iter::once(&row["provider"]).chain(row["boxes"].as_array().into_iter().flatten().map(|place| &place["provider"]));
        let mut providers: Vec<String> = Vec::new();
        for provider in slots.filter_map(Value::as_str).filter(|provider| !provider.is_empty()) {
            let provider = super::insights::provider_name(provider).to_owned();
            if !providers.contains(&provider) { providers.push(provider); }
        }
        if providers.is_empty() { providers.push(agent.unwrap_or(service)); }
        let mut names: Vec<String> = [Some(id.clone()), Some(title.clone()), text(&row["label"]), text(&row["login"]), text(&row["provider"])].into_iter().flatten().collect();
        names.extend(row["boxes"].as_array().into_iter().flatten().filter_map(|place| text(&place["provider"])));
        Some(Account { id, providers, title, names })
    }).collect()
}

/// What an agent named to have the usage of.
#[derive(Debug, PartialEq)]
pub enum Whose {
    Account { id: String, title: String },
    /// All of one agent's or provider's, by its id in the summary.
    Provider(String),
    Several(Vec<String>),
    Nobody,
}

/// The account or agent `wanted` names: one account of several by its own name, else everything
/// its agent used.
pub fn whose(wanted: &str, accounts: &[Account], providers: &Value) -> Whose {
    let folded = |text: &str| text.trim().to_lowercase();
    let wanted = folded(wanted);
    let exact: Vec<&Account> = accounts.iter().filter(|account| account.names.iter().any(|name| folded(name) == wanted)).collect();
    let found = if exact.is_empty() {
        accounts.iter().filter(|account| account.names.iter().any(|name| folded(name).contains(&wanted)) || account.providers.iter().any(|provider| folded(provider).contains(&wanted))).collect()
    } else {
        exact
    };
    if let Some(first) = found.first() {
        let of_agent = |account: &Account| account.providers[0] == first.providers[0];
        // (One that's used as several isn't all of any of them.)
        if found.iter().all(|account| of_agent(account) && account.providers.len() == 1) && found.len() == accounts.iter().filter(|account| account.providers.contains(&first.providers[0])).count() {
            return Whose::Provider(first.providers[0].clone());
        }
        return match found.as_slice() {
            [one] => Whose::Account { id: one.id.clone(), title: one.title.clone() },
            several => Whose::Several(several.iter().map(|account| account.title.clone()).collect()),
        };
    }
    let used: Vec<&Value> = providers.as_array().into_iter().flatten()
        .filter(|row| ["id", "name"].iter().any(|field| row[*field].as_str().is_some_and(|name| folded(name).contains(&wanted)))).collect();
    match used.as_slice() {
        [] => Whose::Nobody,
        [one] => Whose::Provider(one["id"].as_str().unwrap_or_default().to_owned()),
        several => Whose::Several(several.iter().filter_map(|row| row["name"].as_str().map(str::to_owned)).collect()),
    }
}

/// "$1,234.57", as the Insights page has it.
pub fn cost(value: f64) -> String {
    let cents = (value.max(0.) * 100.).round() as u64;
    let digits = (cents / 100).to_string();
    let mut grouped = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at) % 3 == 0 { grouped.push(','); }
        grouped.push(digit);
    }
    format!("${grouped}.{:02}", cents % 100)
}

/// "262M", "82.8M", "860K", as the Insights page has it.
pub fn tokens(value: f64) -> String {
    let value = value.max(0.);
    for (scale, unit) in [(1e9, "B"), (1e6, "M"), (1e3, "K")] {
        if value >= scale {
            let amount = value / scale;
            return if amount >= 100. || unit == "K" { format!("{amount:.0}{unit}") } else { format!("{amount:.1}{unit}") };
        }
    }
    format!("{value:.0}")
}

fn number(row: &Value, field: &str) -> f64 {
    row[field].as_f64().unwrap_or_default()
}

/// "$6.00, 3.0M tokens", with what of its calls that leaves out. What nothing is known of is said as
/// that, not as a zero.
fn figures(row: &Value) -> String {
    let (unpriced, partial) = (row["unpriced"].as_u64().unwrap_or(0), row["partial"].as_u64().unwrap_or(0));
    let calls = |n: u64| format!("{n} call{}", if n == 1 { "" } else { "s" });
    let (spent, used) = (number(row, "cost"), number(row, "tokens"));
    if used == 0. && partial > 0 { return format!("not known, as no token count is given for its {}", calls(partial)); }
    let mut said = if spent == 0. && unpriced > 0 { format!("{} tokens, no list price known", tokens(used)) } else { format!("{}, {} tokens", cost(spent), tokens(used)) };
    let mut less = Vec::new();
    if partial > 0 { less.push(format!("{} not all in it, as their token counts aren't given", calls(partial))); }
    let unpriced = unpriced.saturating_sub(partial);
    if unpriced > 0 && spent > 0. { less.push(format!("no list price known for {}, so only their tokens count", calls(unpriced))); }
    if !less.is_empty() { said.push_str(&format!(" ({})", less.join("; "))); }
    said
}

pub struct Asked<'a> {
    pub days: u16,
    /// The account, agent or session it's narrowed to.
    pub about: Option<&'a str>,
    pub session: bool,
    pub now: u64,
    pub zone: TimeZone,
}

impl Asked<'_> {
    fn moment(&self, at: u64) -> Option<String> {
        let zoned = |ms: u64| Some(Timestamp::from_millisecond(i64::try_from(ms).ok()?).ok()?.to_zoned(self.zone.clone()));
        let (at, now) = (zoned(at)?, zoned(self.now)?);
        Some(at.strftime(if at.date() == now.date() { "%H:%M" } else { "%b %-d, %H:%M" }).to_string())
    }

    fn period(&self) -> String {
        if self.days == 1 { "today".into() } else { format!("in the last {} days, today included", self.days) }
    }
}

/// Usage in words. `reaches`: whether the asker may read a row's conversation or bot; one it
/// can't is only counted. `accounts`: what each account of an agent with several used, none where
/// that isn't counted yet.
pub fn describe(summary: &Value, asked: &Asked, accounts: &[(String, Option<Value>)], reaches: &dyn Fn(&Value) -> bool) -> String {
    let about = asked.about.map(|about| format!(" by {about}")).unwrap_or_default();
    let period = asked.period();
    let told: Vec<&Value> = summary["behindComputers"].as_array().into_iter().flatten().map(|each| &each["id"]).collect();
    let pending: Vec<&str> = summary["pendingComputers"].as_array().into_iter().flatten().filter(|each| !told.contains(&&each["id"])).filter_map(|each| each["name"].as_str()).collect();
    let mut behind: Vec<String> = pending.iter().map(|name| format!("What ran on {name} isn't counted yet: it hasn't sent it.")).collect();
    for each in summary["updatingComputers"].as_array().into_iter().flatten() {
        let Some(name) = each["name"].as_str().filter(|name| !pending.contains(name)) else { continue };
        behind.push(match each["at"].as_u64().and_then(|at| asked.moment(at)) {
            Some(at) => format!("{name}'s latest is still on its way: what ran there after {at} isn't in it."),
            None => format!("{name}'s latest is still on its way: what ran there lately may not be in it."),
        });
    }
    // (Another computer has none of a session that ran here.)
    let ran: Vec<&Value> = summary["lists"].as_array().into_iter().flatten().filter(|list| list["key"] == "computers").flat_map(|list| list["rows"].as_array().into_iter().flatten()).map(|row| &row["id"]).collect();
    for each in summary["behindComputers"].as_array().into_iter().flatten().filter(|each| !asked.session || ran.is_empty() || ran.contains(&&each["id"])) {
        let name = each["name"].as_str().unwrap_or("Another computer");
        let away = each["away"] == true;
        if each["older"] == true {
            behind.push(format!("{name} has an older version of Kuvo that doesn't send its usage: what ran there isn't in it."));
            continue;
        }
        if each["cutOff"] == true {
            behind.push(match each["at"].as_u64().and_then(|at| asked.moment(at)) {
                Some(at) => format!("This computer can't reach {name} now: what ran there after {at} isn't in it."),
                None => format!("This computer can't reach {name} now: what ran there lately may not be in it."),
            });
            continue;
        }
        behind.push(match each["at"].as_u64().and_then(|at| asked.moment(at)) {
            Some(at) if away => format!("{name} is out of reach: what ran there after {at} isn't in it."),
            Some(at) => format!("{name} last sent its usage at {at}: what ran there since isn't in it."),
            None if away => format!("{name} is out of reach: what ran there lately may not be in it."),
            None => format!("{name} hasn't sent its latest yet: what ran there lately may not be in it."),
        });
    }
    let behind = (!behind.is_empty()).then(|| behind.join(" "));
    match summary["state"].as_str() {
        Some("ready") => {}
        Some("empty") if summary["settling"] != true => {
            let mut said = format!("No usage{about} is counted {period}. A turn is counted a moment after it runs.");
            if let Some(behind) = behind { said.push_str(&format!(" {behind}")); }
            return said;
        }
        _ => return format!("Kuvo is still counting the usage on this computer, so what was used{about} {period} isn't known yet. Try again in a minute."),
    }
    let totals = &summary["totals"];
    let mut out = format!("Used{about} {period}, as the Insights page counts it: {}.\n", figures(totals));
    out.push_str("The price is what those tokens cost at the provider's list price: not a bill, and a plan isn't charged by it. Tokens are all that were processed, those read from cache too");
    match totals["cacheRate"].as_f64() {
        Some(rate) => { let _ = write!(out, " ({:.0}% of the input was).", rate * 100.); }
        None => out.push('.'),
    }
    if summary["settling"] == true && let Some(at) = summary["asOf"].as_u64() {
        if summary["countedAt"].is_null() {
            out.push_str(" Kuvo is still counting for the first time, so there's more than this. Ask again in a minute for all of it.");
        } else if let Some(at) = asked.moment(at) {
            let _ = write!(out, " Counted up to {at}.");
        }
    }
    if let Some(behind) = behind { let _ = write!(out, " {behind}"); }

    let list = |key: &str| summary["lists"].as_array().into_iter().flatten().find(|list| list["key"] == key).and_then(|list| list["rows"].as_array()).cloned().unwrap_or_default();
    let named = |row: &Value| row["name"].as_str().unwrap_or("Unknown").to_owned();
    let section = |out: &mut String, title: &str, lines: Vec<String>| {
        if !lines.is_empty() { let _ = write!(out, "\n\n{title}:\n{}", lines.join("\n")); }
    };
    let plain = |rows: &[Value]| -> Vec<String> {
        let mut lines: Vec<String> = rows.iter().take(MOST).map(|row| {
            format!("- {}: {}", named(row), figures(row))
        }).collect();
        if rows.len() > MOST { lines.push(format!("- {} more, each less", rows.len() - MOST)); }
        lines
    };
    section(&mut out, "By agent or provider", plain(&list("providers")));
    section(&mut out, "By account", accounts.iter().map(|(title, totals)| format!("- {title}: {}", totals.as_ref().map_or_else(|| "not counted yet".into(), figures))).collect());
    section(&mut out, "By model", plain(&list("models")));
    let computers = list("computers");
    if computers.len() > 1 { section(&mut out, "By computer", plain(&computers)); }

    if asked.session {
        let parts = list("sessions").len();
        if parts > 1 { let _ = write!(out, "\n\nIts {} subagent{} are in it.", parts - 1, if parts == 2 { "" } else { "s" }); }
        return out;
    }
    let (mut lines, mut hidden, mut more) = (Vec::new(), Vec::new(), 0);
    for row in list("bots") {
        if !reaches(&row) { hidden.push(row); continue; }
        if lines.len() >= MOST { more += 1; continue; }
        let bot = row["kind"] == "bot";
        let note = row["note"].as_str().filter(|note| *note != "No bot").map(|note| format!(", {note}")).unwrap_or_default();
        let mut line = if bot { format!("- {} (bot{note}): {}", named(&row), figures(&row)) } else {
            format!("- “{}” ({}{note}): {}", named(&row), row["id"].as_str().unwrap_or_default(), figures(&row))
        };
        for session in row["sessions"].as_array().into_iter().flatten().filter(|session| session["note"] != "Own chat" && reaches(session)).take(UNDER) {
            let _ = write!(line, "\n  - of it “{}” ({}): {}", named(session), session["id"].as_str().unwrap_or_default(), figures(session));
        }
        lines.push(line);
    }
    if more > 0 { lines.push(format!("- {more} more, each less")); }
    if !hidden.is_empty() {
        let sum = |field: &str| hidden.iter().map(|row| number(row, field)).sum::<f64>();
        let calls = |field: &str| hidden.iter().filter_map(|row| row[field].as_u64()).sum::<u64>();
        let sum = serde_json::json!({ "cost": sum("cost"), "tokens": sum("tokens"), "unpriced": calls("unpriced"), "partial": calls("partial") });
        lines.push(format!("- {} you can't read (archived, deleted or in a group chat): {}", hidden.len(), figures(&sum)));
    }
    section(&mut out, "By bot and session, most first", lines);
    out
}

/// Why no session has a share of a limit, said wherever limits stand beside usage.
pub const NO_SHARE: &str = "No provider says how much of a limit one session used. The price and tokens above show what used most, not its percentage.";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn asked(days: u16) -> Asked<'static> {
        Asked { days, about: None, session: false, now: 1_766_556_600_000, zone: TimeZone::UTC }
    }

    #[test]
    fn figures_read_as_the_insights_page_has_them() {
        assert_eq!([943., 1234.567, 0.].map(cost), ["$943.00", "$1,234.57", "$0.00"]);
        assert_eq!([262_000_000., 82_800_000., 860_000., 12.].map(tokens), ["262M", "82.8M", "860K", "12"]);
    }

    #[test]
    fn usage_names_only_what_the_asker_can_read_and_says_what_isnt_known() {
        let row = |kind: &str, id: &str, name: &str, cost: f64, tokens: u64| json!({ "kind": kind, "id": id, "name": name, "cost": cost, "tokens": tokens });
        let mut bot = row("bot", "bot_a", "Mira", 6., 3_000_000);
        bot["note"] = json!("2 sessions");
        bot["sessions"] = json!([row("session", "ses_a1", "Nightly run", 5., 2_500_000), row("session", "ses_gone", "Secret plan", 1., 500_000)]);
        let mut grok = row("provider", "cursor", "Grok Build", 0., 0);
        (grok["unpriced"], grok["partial"]) = (json!(12), json!(12));
        let summary = json!({
            "state": "ready", "totals": { "cost": 9.5, "tokens": 5_200_000, "cacheRate": 0.83 }, "settling": true, "asOf": 1_766_556_000_000_u64, "countedAt": 1_766_556_000_000_u64,
            "pendingComputers": [{ "id": "k", "name": "Lab" }], "behindComputers": [{ "id": "a", "name": "Attic", "away": true, "at": 1_766_555_000_000_u64 }],
            "lists": [
                { "key": "bots", "rows": [bot, row("session", "ses_b", "Fix login", 2.5, 2_000_000), row("session", "ses_gone", "Secret plan", 1., 200_000)] },
                { "key": "providers", "rows": [row("provider", "claude", "Claude Code", 9.5, 5_200_000), grok] },
                { "key": "models", "rows": [] }, { "key": "computers", "rows": [row("computer", "k", "Studio", 9.5, 5_200_000)] },
            ],
        });
        let said = describe(&summary, &asked(1), &[], &|row| row["id"] != "ses_gone");
        assert!(said.starts_with("Used today, as the Insights page counts it: $9.50, 5.2M tokens.\n"), "{said}");
        for words in ["83% of the input was", "Counted up to 06:00.", "What ran on Lab isn't counted yet", "Attic is out of reach: what ran there after 05:43 isn't in it.", "- Mira (bot, 2 sessions): $6.00, 3.0M tokens\n  - of it “Nightly run” (ses_a1): $5.00",
            "- “Fix login” (ses_b): $2.50, 2.0M tokens", "- 1 you can't read (archived, deleted or in a group chat): $1.00, 200K tokens",
            "- Grok Build: not known, as no token count is given for its 12 calls"] {
            assert!(said.contains(words), "{words}\n---\n{said}");
        }
        assert_eq!(figures(&json!({ "cost": 0, "tokens": 5000, "unpriced": 2 })), "5K tokens, no list price known");
        assert_eq!(figures(&json!({ "cost": 1.5, "tokens": 5000, "unpriced": 2, "partial": 1 })), "$1.50, 5K tokens (1 call not all in it, as their token counts aren't given; no list price known for 1 call, so only their tokens count)");
        assert!(!said.contains("Secret plan") && !said.contains("ses_gone") && !said.contains("By computer"), "{said}");
        let mut first = summary.clone();
        first.as_object_mut().unwrap().remove("countedAt");
        assert!(describe(&first, &asked(1), &[], &|_| true).contains("still counting for the first time"));
        // What isn't counted yet is never a zero.
        let loading = describe(&json!({ "state": "loading", "totals": { "cost": 0, "tokens": 0 } }), &asked(7), &[], &|_| true);
        assert!(loading.contains("isn't known yet") && !loading.contains('0'), "{loading}");
        assert!(describe(&json!({ "state": "empty" }), &asked(7), &[], &|_| true).starts_with("No usage is counted in the last 7 days"));
        assert!(describe(&json!({ "state": "empty", "settling": true }), &asked(7), &[], &|_| true).starts_with("Kuvo is still counting"));
        assert!(describe(&json!({ "state": "empty", "behindComputers": [{ "id": "lab", "name": "Lab", "away": false, "older": true }] }), &asked(7), &[], &|_| true).contains("Lab has an older version of Kuvo"));
    }

    #[test]
    fn an_account_is_named_by_its_own_name_or_its_agents() {
        let accounts = accounts(&json!([
            { "id": "claude:1", "provider": "claude-code", "service": "claude", "agent": "claude", "title": "Claude Code · Max", "boxes": [{ "provider": "claude-code" }] },
            { "id": "claude:2", "provider": "claude-code@work", "service": "claude", "agent": "claude", "title": "Claude Code · Work", "boxes": [{ "provider": "claude-code@work" }] },
            { "id": "codex:1", "provider": "codex-cli", "service": "codex", "agent": "codex", "title": "Codex", "boxes": [] },
        ]));
        let used = json!([{ "id": "opencode", "name": "OpenCode" }, { "id": "openrouter", "name": "OpenRouter" }]);
        let whose = |name: &str| whose(name, &accounts, &used);
        assert_eq!(whose("Claude"), Whose::Provider("claude".into()));
        assert_eq!(whose("claude code · work"), Whose::Account { id: "claude:2".into(), title: "Claude Code · Work".into() });
        assert_eq!(whose("claude-code@work"), Whose::Account { id: "claude:2".into(), title: "Claude Code · Work".into() });
        assert_eq!(whose("codex"), Whose::Provider("codex".into()));
        assert_eq!(whose("OpenCode"), Whose::Provider("opencode".into()));
        assert_eq!(whose("open"), Whose::Several(vec!["OpenCode".into(), "OpenRouter".into()]));
        assert_eq!(whose("Gemini"), Whose::Nobody);
        // One subscription used through OpenCode is counted under OpenCode's name for it.
        let through = super::accounts(&json!([{ "id": "copilot#1", "provider": "github-copilot", "service": "copilot", "title": "Copilot", "boxes": [{ "provider": "github-copilot" }] }]));
        assert_eq!(super::whose("Copilot", &through, &used), Whose::Provider("github-copilot".into()));
    }
}
