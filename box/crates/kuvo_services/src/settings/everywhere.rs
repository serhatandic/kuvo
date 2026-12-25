//! What a page says of its choices that count on every computer (`setup_choices`): who changed one, that
//! it waits for the main computer, and which computers can't use it. And what's a computer's own while it's
//! away: its rows, kept by the setup, to change from here (the page `away`).
use kuvo_protocol::settings_pages::{computer, everywhere as words, everywhere::{Instead, Offers}, models, new_sessions::{self, AUTOMATIC}, permissions as rules, updates};
use kuvo_setup::choices;

use super::pages::computer_title;
use super::*;
use crate::setup_choices::{self, Said};

/// How long a change is "just now".
const JUST_NOW: i64 = 3_600_000;

/// The pages whose choices count on every computer.
pub(super) const SHARED: [Section; 6] = [Section::Models, Section::NewSessions, Section::Agents, Section::Browser, Section::Permissions, Section::Updates];

/// Where the setup keeps a row's value; none for a row that isn't one of its choices.
fn choice_of(section: Section, row: &str, own: &str) -> Option<String> {
    let key = match (section, row) {
        (Section::Models, "subagent-model") => choices::SUBAGENT_MODEL,
        (Section::Models, "suggestion-model") => choices::SUGGESTION_MODEL,
        (Section::Models, "subagent-thinking") => choices::SUBAGENT_THINKING,
        (Section::Models, "suggestion-thinking") => choices::SUGGESTION_THINKING,
        (Section::NewSessions, "new-model") => choices::MODEL,
        (Section::NewSessions, new_sessions::LEVEL) => choices::THINKING,
        (Section::NewSessions, new_sessions::PREFIX) => choices::BRANCH_PREFIX,
        (Section::Browser, "search-engine") => choices::SEARCH_ENGINE,
        (Section::Browser, "offers") => choices::OFFERS_TO_SAVE,
        (Section::Browser, "never") => choices::NEVER_OFFERED,
        (Section::Updates, updates::KUVO) => choices::BETAS,
        (Section::Updates, updates::AGENTS) => choices::AGENT_UPDATES,
        (Section::Permissions, rules::START) => choices::START,
        (Section::Permissions, row) if row.starts_with("rule-") => choices::PERMISSIONS,
        (Section::Permissions, row) => return row.strip_prefix("start:").map(|key| choices::of_computer(choices::START, key)),
        (Section::Computer, "keep-awake") => return Some(choices::of_computer(choices::KEEP_AWAKE, own)),
        (Section::Computer, "other-computers") => return Some(choices::of_computer(choices::OTHER_COMPUTERS, own)),
        _ => return None,
    };
    Some(key.to_owned())
}

/// What the row showed while the setup had `kept`; none where it can't say.
fn shown(section: Section, id: &str, kept: &Value) -> Option<Value> {
    match (section, id) {
        (Section::NewSessions, new_sessions::PREFIX) => Some(json!(new_sessions::prefix(kept))),
        // (Whichever model it's for.)
        (Section::Models, id) if models::level(id).is_some() => Some(kept.as_str().and_then(|kept| kept.rsplit_once('#')).map_or(json!(AUTOMATIC), |(_, level)| json!(level))),
        (Section::Models | Section::NewSessions, _) => Some(if kept.is_null() { json!(AUTOMATIC) } else { kept.clone() }),
        (Section::Browser, "search-engine") => kept.is_string().then(|| kept.clone()),
        (Section::Browser, "offers") => Some(json!(*kept != false)),
        // (Nobody's: each computer went on with the kind it had.)
        (Section::Updates, updates::KUVO) => kept.as_bool().map(|betas| json!(if betas { updates::BETAS } else { updates::RELEASES })),
        (Section::Updates, _) => kept.is_string().then(|| kept.clone()),
        // (Nobody chose: each computer asks first.)
        (Section::Permissions, rules::START) => Some(kept.as_str().map_or(json!(kuvo_protocol::approval::FIRST), |mode| json!(mode))),
        (Section::Permissions, _) if id.starts_with("start:") => kept.is_string().then(|| kept.clone()),
        (Section::Permissions, _) => {
            let (action, resource) = rules::rule_of(id)?;
            rules::effect(kept.as_array()?, &action, &resource).map(|effect| json!(effect))
        }
        (Section::Computer, "keep-awake") => computer::awake(Some(kept)).map(|row| row["value"].clone()),
        (Section::Computer, "other-computers") => Some(kept.clone()),
        _ => None,
    }
}

/// When `at` was, in words, and when those are others by the clock.
pub(super) fn when(at: i64, now: i64, zone: &jiff::tz::TimeZone) -> (String, i64) {
    if now - at < JUST_NOW {
        return ("just now".into(), at + JUST_NOW);
    }
    let said = kuvo_peers::stale::when(at, now, zone);
    let midnight = jiff::Timestamp::from_millisecond(now).ok()
        .and_then(|now| now.to_zoned(zone.clone()).tomorrow().ok()?.start_of_day().ok())
        .map_or(i64::MAX, |midnight| midnight.timestamp().as_millisecond());
    let said = if said.starts_with(|first: char| first.is_ascii_digit()) { format!("at {said}") } else { said };
    (said, midnight.min(at + setup_choices::SAID_MS))
}

/// The other computers of the setup, as its choices name them.
struct Others {
    view: Arc<kuvo_peers::setup_lists::View>,
    now: i64,
}

impl Others {
    fn read(ctx: &Context) -> Self {
        Self { view: ctx.settings.peers.view(), now: ctx.settings.peers.now() }
    }

    fn name(&self, key: &str) -> Option<&str> {
        self.view.roster.members.iter().find(|member| kuvo_wire::keys::encode(&member.key) == key).map(|member| member.name.as_str())
    }

    /// The main computer's name, where that's another one and it isn't answering.
    fn main_away(&self) -> Option<&str> {
        let main = self.view.roster.main.filter(|main| Some(*main) != self.view.roster.here)?;
        let away = self.view.away(&main) || self.view.standing(main, self.now).away();
        self.name(&kuvo_wire::keys::encode(&main)).filter(|_| away)
    }

    fn main(&self) -> Option<&str> {
        self.name(&kuvo_wire::keys::encode(&self.view.roster.main?))
    }

    fn main_is_older(&self) -> bool {
        self.view.roster.main.is_some_and(|main| self.view.lacks(&main, kuvo_peers::setup_lists::SETUP_CHOICES))
    }

    /// Those whose Kuvo doesn't know of the choices of `section` yet.
    fn older(&self, section: Section) -> Vec<&str> {
        self.view.roster.members_by_name().into_iter().filter(|member| older(&self.view, &member.key, section)).map(|member| member.name.as_str()).collect()
    }
}

/// Whether a computer's Kuvo is from before the choices of `section` counted there.
pub(super) fn older(view: &kuvo_peers::setup_lists::View, key: &[u8; 32], section: Section) -> bool {
    use kuvo_peers::setup_lists::{SETUP_CHOICES, SETUP_START};
    view.lacks(key, SETUP_CHOICES) || section == Section::Permissions && view.lacks(key, SETUP_START)
}

/// `page` with what's said of its choices. (A search reads their values alone.)
pub(super) async fn dressed(ctx: &Context, section: Section, mut page: Value) -> Value {
    if ctx.searching || !SHARED.contains(&section) && section != Section::Computer {
        return page;
    }
    let Some(accepted) = ctx.settings.setup.choices() else {
        // (One computer alone can still have a model it can't use now.)
        name_and_check(ctx, section, &mut page).await;
        return page;
    };
    let home = ctx.settings.home.clone();
    let now = kuvo_store::now_ms();
    let said = tokio::task::spawn_blocking(move || setup_choices::said(&home, now)).await.unwrap_or_default();
    let others = Others::read(ctx);
    for row in kuvo_protocol::settings_pages::rows_mut(&mut page) {
        let Some(key) = row["id"].as_str().and_then(|id| choice_of(section, id, &accepted.own)) else { continue };
        say(row, section, &key, &said, &others, now);
    }
    name_and_check(ctx, section, &mut page).await;
    if section == Section::Computer && !said.before.is_empty() {
        let (home, named) = (ctx.settings.home.clone(), said.before.clone());
        let values = tokio::task::spawn_blocking(move || setup_choices::before_of(&home, &named)).await.unwrap_or_default();
        let runs = serde_json::to_value(others.view.runs_on(others.now)).unwrap_or_default();
        let had: Vec<_> = said.before.iter().filter_map(|key| had(key, values.get(key), &offers(&runs, ""))).collect();
        if let (Some(groups), false) = (page["groups"].as_array_mut(), had.is_empty()) {
            groups.insert(0, stamped(json!({ "groups": [words::before(&computer_title(ctx).await, &had)] }))["groups"][0].take());
        }
    }
    let theirs = if section == Section::Permissions { "permissions" } else { "choices" };
    if section != Section::Computer && let Some(note) = words::older(&others.older(section), theirs) {
        match page["notes"].as_array_mut() {
            Some(notes) => notes.push(note),
            None => page["notes"] = json!([note]),
        }
    }
    page
}

/// A choice as the card that says what a computer had before names it, and what it was in words.
fn had(key: &str, value: Option<&Value>, computers: &[Offers]) -> Option<words::Had> {
    let what = named(key)?;
    let said = value.and_then(|value| Some(match key {
        choices::MODEL | choices::SUBAGENT_MODEL => {
            let model = value.as_str()?;
            words::model_name(model, computers).unwrap_or(model).to_owned()
        }
        choices::AGENT => {
            let agent = value.as_str()?;
            words::agent_name(agent, computers).unwrap_or_else(|| agent.to_owned())
        }
        choices::THINKING => kuvo_protocol::settings_pages::new_sessions::thinking_title(value.as_str()?),
        choices::SUBAGENT_THINKING | choices::SUGGESTION_THINKING => new_sessions::thinking_title(value.as_str()?.rsplit_once('#')?.1),
        choices::PERMISSIONS => match value.as_array()?.len() {
            1 => "1 rule for agents".to_owned(),
            many => format!("{many} rules for agents"),
        },
        choices::BRANCH_PREFIX if value == "" => "no branch prefix".to_owned(),
        choices::BRANCH_PREFIX | choices::COMMIT_INSTRUCTIONS | choices::PULL_REQUEST_INSTRUCTIONS => format!("“{}”", start(value.as_str()?)),
        choices::SEARCH_ENGINE => crate::browser::settings::engine_name(value.as_str()?)?.to_owned(),
        choices::OFFERS_TO_SAVE => (if value == false { "no offers to save sign-ins" } else { "offers to save sign-ins" }).to_owned(),
        choices::BETAS => (if value == true { "betas" } else { "full releases only" }).to_owned(),
        choices::AGENT_UPDATES => match updates::AgentUpdates::parse(value.as_str()?)? {
            updates::AgentUpdates::Itself => "agents that update by themselves",
            updates::AgentUpdates::Early => "agents that get early versions too",
            updates::AgentUpdates::Asks => "agents that wait for you",
        }.to_owned(),
        choices::NEVER_OFFERED => match value.as_array()?.len() {
            1 => "1 site never offered".to_owned(),
            many => format!("{many} sites never offered"),
        },
        _ => return None,
    }));
    let says_it_all = matches!(key, choices::PERMISSIONS | choices::OFFERS_TO_SAVE | choices::NEVER_OFFERED | choices::BETAS | choices::AGENT_UPDATES) || said.as_deref() == Some("no branch prefix");
    Some(words::Had { what, value: said, says_it_all })
}

/// The first words of a text, on one line.
fn start(text: &str) -> String {
    const MOST: usize = 40;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MOST {
        return line;
    }
    let cut: String = line.chars().take(MOST).collect();
    format!("{}…", cut.rsplit_once(' ').map_or(cut.as_str(), |(whole, _)| whole))
}

fn named(key: &str) -> Option<&'static str> {
    Some(match key {
        choices::MODEL => "default model",
        choices::SUBAGENT_MODEL => "model for subagents",
        choices::SUGGESTION_MODEL => "suggestions",
        choices::SUBAGENT_THINKING => "thinking for subagents",
        choices::SUGGESTION_THINKING => "thinking for suggestions",
        choices::AGENT => "agent for new sessions",
        choices::THINKING => "thinking level",
        choices::PERMISSIONS => "permissions",
        choices::BRANCH_PREFIX => "branch prefix",
        choices::COMMIT_INSTRUCTIONS => "commit instructions",
        choices::PULL_REQUEST_INSTRUCTIONS => "pull request instructions",
        choices::SEARCH_ENGINE => "search engine",
        choices::OFFERS_TO_SAVE => "choice about saving sign-ins",
        choices::BETAS => "choice of betas",
        choices::AGENT_UPDATES => "choice for agents’ updates",
        choices::NEVER_OFFERED => "list of sites never offered",
        _ => return None,
    })
}

// The settings files can already reflect a local edit while the setup worker
// still describes the previous value. Verify the value before naming its author.
fn describes(section: Section, row: &Value, kept: &Value) -> bool {
    let id = row["id"].as_str().unwrap_or_default();
    if section == Section::Browser && id == "never" {
        let Some(items) = row["items"].as_array() else { return false };
        return items.iter().map(|item| &item["title"]).eq(kept.as_array().into_iter().flatten());
    }
    shown(section, id, kept).as_ref() == Some(&row["value"])
}

fn say(row: &mut Value, section: Section, key: &str, said: &Said, others: &Others, now: i64) {
    if let Some(waiting) = said.waiting.get(key) {
        if !describes(section, row, &waiting.value) { return; }
        // (One rule changed: the others are as the main computer has them.)
        if said.agreed.get(key).is_some_and(|agreed| describes(section, row, agreed)) { return; }
        // (Its own counts here at once, and nowhere else.)
        // (A main computer that doesn't know of the choices leaves a change unanswered.)
        let updates = waiting.updates || others.main_is_older();
        let main = if updates { others.main() } else { others.main_away() };
        if let Some(main) = main.filter(|_| choices::whose(key).is_none()) {
            words::waits(row, main, updates);
        }
        return;
    }
    let Some(changed) = said.changed.get(key) else { return };
    if !said.agreed.get(key).is_some_and(|value| describes(section, row, value)) {
        return;
    }
    let was = shown(section, row["id"].as_str().unwrap_or_default(), &changed.was);
    // (One rule changed: the others are as they were.)
    if was.is_some() && was.as_ref() == Some(&row["value"]) {
        return;
    }
    let (when, until) = when(changed.at, now, &jiff::tz::TimeZone::system());
    let undo = was.clone().filter(|_| row["can"] == true);
    let was = was.and_then(|was| words::value_words(row, &was));
    let who = others.name(&changed.by).unwrap_or("Another computer").to_owned();
    words::changed(row, &who, &when, was.as_deref(), undo, Some(until));
    // (Said instead of what the row is for.)
    if let Some(row) = row.as_object_mut() {
        row.shift_remove("line");
    }
}

/// What each computer that's here offers (`runs`: what sessions can run on), this one called `title`.
fn offers<'a>(runs: &'a Value, title: &'a str) -> Vec<Offers<'a>> {
    offers_of(runs, title, |each| each["away"] != true)
}

fn offers_of<'a>(runs: &'a Value, title: &'a str, counts: impl Fn(&Value) -> bool) -> Vec<Offers<'a>> {
    runs["computers"].as_array().into_iter().flatten()
        .filter(|each| each["pending"] != true && counts(each))
        .map(|each| {
            let here = each["here"] == true;
            Offers { name: if here { title } else { each["computer"]["name"].as_str().unwrap_or_default() }, here, offered: &each["offered"] }
        }).collect()
}

/// Says of each model to pick where it runs, when that isn't everywhere. Names a model this computer
/// doesn't offer as another does, and says which computers can't use what's chosen, and what happens there.
async fn name_and_check(ctx: &Context, section: Section, page: &mut Value) {
    if !matches!(section, Section::Models | Section::NewSessions) {
        return;
    }
    let others = Others::read(ctx);
    let runs = serde_json::to_value(others.view.runs_on(others.now)).unwrap_or_default();
    let title = computer_title(ctx).await;
    let computers = offers(&runs, &title);
    // (One that's away still has the models it told of.)
    let everyone = offers_of(&runs, &title, |_| true);
    for row in kuvo_protocol::settings_pages::rows_mut(page) {
        for choice in row.get_mut("choices").and_then(Value::as_array_mut).into_iter().flatten().filter(|choice| choice["model"].is_object()) {
            if let Some(place) = choice["id"].as_str().and_then(|id| words::only_on(id, &everyone)) {
                choice["place"] = json!(place);
            }
        }
        let Some(value) = row["value"].as_str().filter(|value| *value != AUTOMATIC).map(str::to_owned) else { continue };
        let cant = match row["id"].as_str() {
            Some("new-model") => words::cant_use_model(&value, &computers, &everyone, Instead::LastUsed),
            Some("subagent-model") => words::cant_use_model(&value, &computers, &everyone, Instead::SubagentsUseTheirs),
            // (Why not here is the row's own notice, with the way out.)
            Some("suggestion-model") => {
                let told = !row["notice"].is_null();
                let computers: Vec<_> = computers.iter().filter(|each| !(told && each.here)).copied().collect();
                words::cant_use_model(&value, &computers, &everyone, Instead::KuvoPicks)
            }
            _ => None,
        };
        if let Some(line) = cant {
            row["line"] = json!(line);
        }
        if let Some(name) = words::model_name(&value, &everyone) {
            for choice in row.get_mut("choices").and_then(Value::as_array_mut).into_iter().flatten().filter(|choice| choice["id"] == value && choice["title"] == value) {
                choice["title"] = json!(name);
            }
            if let Some(shown) = row["words"].as_str().and_then(|shown| shown.strip_prefix(value.as_str())) {
                row["words"] = json!(format!("{name}{shown}"));
            }
        }
    }
}

/// The person saw what was chosen on this computer before.
pub(super) async fn seen(ctx: &Context) -> Result<(), Refusal> {
    let home = ctx.settings.home.clone();
    tokio::task::spawn_blocking(move || {
        let named = setup_choices::said(&home, kuvo_store::now_ms()).before;
        setup_choices::before_seen(&home, &named)
    }).await.map_err(io::Error::other).flatten()
        .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn’t be saved: {error}")))
}

/// What was chosen on this computer before is used on every computer.
pub(super) async fn use_before(ctx: &Context) -> Result<(), Refusal> {
    let paths = crate::config::ConfigPaths::for_home(&ctx.settings.home, kuvo_os::platform::ON_MAC);
    tokio::task::spawn_blocking(move || {
        let named = setup_choices::said(&paths.home, kuvo_store::now_ms()).before;
        setup_choices::use_before(&paths, &named)
    }).await.map_err(|error| error.to_string()).flatten()
        .map_err(|error| refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn’t be used: {error}.")))
}

/// What's each other computer's own, as the setup has it: a group for each, by its key.
pub(super) async fn away(ctx: &Context) -> Value {
    let mut groups = Vec::new();
    if let Some(accepted) = ctx.settings.setup.choices() {
        let home = ctx.settings.home.clone();
        let said = tokio::task::spawn_blocking(move || setup_choices::said(&home, kuvo_store::now_ms())).await.unwrap_or_default();
        let others = Others::read(ctx);
        let runs = others.view.runs_on(others.now);
        for member in others.view.roster.members_by_name() {
            let key = kuvo_wire::keys::encode(&member.key);
            let heard = runs.computers.iter().find(|each| each.computer.id == key).and_then(|each| each.last_seen.as_ref()?.as_f64());
            let rows = [choices::KEEP_AWAKE, choices::OTHER_COMPUTERS].into_iter().filter_map(|name| {
                let choice = choices::of_computer(name, &key);
                let waiting = said.waiting.get(&choice);
                let value = waiting.map(|waiting| &waiting.value).or_else(|| accepted.fields.get(&choice))?;
                let mut row = if name == choices::KEEP_AWAKE { computer::awake(Some(value))? } else { computer::others(Ok(value.as_bool()?)) };
                row["id"] = json!(format!("{}:{key}", row["id"].as_str()?));
                // (One it hasn't been there to take.)
                let newer = accepted.made.get(&choice).is_some_and(|made| made.by != key && heard.is_none_or(|heard| made.at as f64 > heard));
                if waiting.is_some() || newer {
                    words::saved_for(&mut row, &member.name);
                }
                Some(row)
            }).collect::<Vec<_>>();
            if !rows.is_empty() {
                groups.push(json!({ "id": key, "title": member.name, "rows": rows }));
            }
        }
    }
    stamped(page("away", "Computers That Are Away", groups))
}

pub(super) async fn change_away(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let no = || bad("That isn't something to change.");
    let (row, key) = at["id"].as_str().and_then(|id| id.split_once(':')).ok_or_else(no)?;
    let (choice, value) = match row {
        "keep-awake" => {
            let choice = choices::of_computer(choices::KEEP_AWAKE, key);
            let mut given = computer::awake_given(value).ok_or_else(|| bad("Pick one of its choices."))?;
            if given.get("awakeOnBattery").is_none() {
                given["awakeOnBattery"] = ctx.settings.setup.choices().and_then(|kept| kept.fields.get(&choice).map(|kept| kept["awakeOnBattery"].clone())).unwrap_or_default();
            }
            (choice, given)
        }
        "other-computers" => (choices::of_computer(choices::OTHER_COMPUTERS, key), value.clone()),
        _ => return Err(no()),
    };
    if choices::checked(&choice, &value).is_none() {
        return Err(no());
    }
    setup_choices::choose_for(&ctx.settings.home, &ctx.settings.setup, &choice, value).await
}

/// What an agent may do on the page of what's away by itself (`marks`). (Whether one takes work
/// from the others is never an agent's to say of another computer: `by_agents::judged`.)
pub(super) const AWAY_MARKS: &[Marked] = &[
    asks("keep-awake:*", None),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_said_by_the_clock_until_a_day_later() {
        let zone = jiff::tz::db().get("Europe/Istanbul").unwrap();
        // 2026-12-06 12:00 there.
        let (noon, hour) = (1_796_547_600_000, 3_600_000);
        assert_eq!(when(noon - 60_000, noon, &zone), ("just now".into(), noon - 60_000 + hour));
        assert_eq!(when(noon - 2 * hour, noon, &zone), ("at 10:00".into(), noon + 12 * hour));
        assert_eq!(when(noon - 14 * hour, noon, &zone), ("yesterday at 22:00".into(), noon + 10 * hour));
    }

    #[test]
    fn only_the_current_choice_can_describe_a_row() {
        let row = json!({"id":"never", "items":[{"title":"example.org"}]});
        assert!(describes(Section::Browser, &row, &json!(["example.org"])));
        assert!(!describes(Section::Browser, &row, &json!(["example.org", "example.com"])));
        let engine = json!({"id":"search-engine", "value":"duckDuckGo"});
        assert!(!describes(Section::Browser, &engine, &Value::Null));
        assert!(describes(Section::Browser, &engine, &json!("duckDuckGo")));
    }

    #[test]
    fn what_a_row_showed_is_read_from_what_the_setup_had() {
        assert_eq!(shown(Section::NewSessions, "new-model", &Value::Null), Some(json!("automatic")));
        assert_eq!(shown(Section::NewSessions, "branch-prefix", &Value::Null), Some(json!("kuvo/")));
        let kept = json!([{ "action": "shell", "resource": "git push *", "effect": "ask" }]);
        assert_eq!(shown(Section::Permissions, &rules::rule_id("shell", "git push *"), &kept), Some(json!("ask")));
        assert_eq!(shown(Section::Permissions, &rules::rule_id("shell", "npm test *"), &kept), None, "there was none");
        assert_eq!(shown(Section::Permissions, rules::START, &Value::Null), Some(json!("askFirst")));
        assert_eq!(shown(Section::Permissions, "start:devbox", &Value::Null), None, "as on the others");
        assert_eq!(shown(Section::Browser, "offers", &Value::Null), Some(json!(true)));
        assert_eq!(shown(Section::Computer, "keep-awake", &json!({ "keepsAwake": true, "awakeOnBattery": false })), Some(json!("plugged-in")));
        assert_eq!(shown(Section::Browser, "never", &json!([])), None);
    }
}
