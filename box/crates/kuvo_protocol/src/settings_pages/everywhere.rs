//! What a page says of a choice that counts on every computer, beside the choice itself: who changed it and
//! what it was, that the others don't have it yet, which computers can't use it and what happens there,
//! and what a computer had before its setup's choices counted there too.

use serde_json::{Value, json};

use super::{every_account::Standing, in_words, storage::apart};

/// Adds to `row` that `who` (a computer) changed it `when` ("just now", "at 21:40"), and that it was
/// `was` in words, where that's short enough to say; `undo` is that value, to choose it again.
/// `changes_at`: when these words are others by the clock alone (Unix ms).
pub fn changed(row: &mut Value, who: &str, when: &str, was: Option<&str>, undo: Option<Value>, changes_at: Option<i64>) {
    let was = was.map(|was| format!(" It was {was}.")).unwrap_or_default();
    row["said"] = json!({ "words": format!("{who} changed this {when}.{was}") });
    if let Some(value) = undo {
        row["said"]["undo"] = json!({ "title": "Undo", "value": value });
    }
    if let Some(at) = changes_at {
        row["said"]["wordsChangeAt"] = json!(at);
    }
}

/// Adds to `row` that the change made here waits for `main`, the main computer: until it answers, or
/// (`updates`) until it has a Kuvo that knows of it.
pub fn waits(row: &mut Value, main: &str, updates: bool) {
    let until = if updates { "updates" } else { "is back" };
    row["said"] = json!({ "words": format!("Your other computers use it once {main} {until}.") });
}

/// Adds to a row of a computer that's away that what was changed waits for it.
pub fn saved_for(row: &mut Value, name: &str) {
    row["said"] = json!({ "words": format!("Saved. It counts once {name} is back.") });
}

/// `value`, a row's, in words: its choice's title, on or off, or a short text; none for what's too
/// long to say in passing.
pub fn value_words(row: &Value, value: &Value) -> Option<String> {
    if let Some(on) = value.as_bool() {
        return Some(if on { "on" } else { "off" }.to_owned());
    }
    let text = value.as_str()?;
    if let Some(choices) = row["choices"].as_array() {
        let title = choices.iter().find(|choice| choice["id"] == text).and_then(|choice| choice["title"].as_str())?;
        return Some(title.trim_end_matches(" (Default)").trim_end_matches(" (Your Rule)").to_owned());
    }
    if !row["lines"].is_null() || text.chars().count() > 60 {
        return None;
    }
    Some(if text.is_empty() { "empty".to_owned() } else { format!("“{text}”") })
}

/// A computer as the page names it, and the models it offers (`offered` of `kuvo/setup/runs-on`).
#[derive(Clone, Copy)]
pub struct Offers<'a> {
    pub name: &'a str,
    pub here: bool,
    pub offered: &'a Value,
}

/// Why a computer can't use a model or an agent.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Lack {
    SignedOut(String),
    Missing(String),
    Cant(Option<String>),
}

/// A provider without its account: every account of an agent runs the same models.
fn base(provider: &str) -> &str {
    provider.split('@').next().unwrap_or(provider)
}

fn list<'a>(offered: &'a Value, key: &str) -> impl Iterator<Item = &'a Value> + use<'a> {
    offered[key].as_array().into_iter().flatten()
}

fn is(value: &Value, provider: &str) -> bool {
    value.as_str().is_some_and(|given| base(given) == provider)
}

fn split(model: &str) -> Option<(&str, &str)> {
    model.split_once('/').map(|(provider, id)| (base(provider), id))
}

fn listed<'a>(offered: &'a Value, provider: &str, id: &str) -> Option<&'a Value> {
    list(offered, "models").find(|model| is(&model["providerID"], provider) && (model["id"] == id || list(model, "aliases").any(|alias| alias == id)))
}

/// `model`'s name on any of `computers`: one of them may offer what this one doesn't.
pub fn model_name<'a>(model: &str, computers: &[Offers<'a>]) -> Option<&'a str> {
    let (provider, id) = split(model)?;
    computers.iter().find_map(|each| listed(each.offered, provider, id)?["name"].as_str())
}

/// The coding agent sessions start on, by its name on any computer that has it.
pub fn agent_name(agent: &str, computers: &[Offers]) -> Option<String> {
    if agent == super::new_sessions::OPENCODE {
        return Some("OpenCode".to_owned());
    }
    provider_name(base(agent), computers)
}

fn provider_name(provider: &str, computers: &[Offers]) -> Option<String> {
    computers.iter().find_map(|each| {
        let row = list(each.offered, "providers").find(|row| is(&row["id"], provider))?;
        row["account"]["agentName"].as_str().or_else(|| row["name"].as_str()).map(str::to_owned)
    })
}

/// What keeps the computer from running `provider`'s models; none where it can, or it isn't certain.
fn lacks(offered: &Value, provider: &str, side: Option<&str>, name: Option<String>) -> Option<Lack> {
    let known = |side: &str| offered["known"][side] == true;
    let certain = match side {
        Some(side) => known(side),
        None => known("agents") && known("engine"),
    };
    // (An account still being asked for its models may well run it.)
    if !certain || list(offered, "listing").any(|id| is(id, provider)) {
        return None;
    }
    if list(offered, "models").any(|model| is(&model["providerID"], provider)) {
        return None;
    }
    let states: Vec<_> = list(offered, "unavailable").filter(|row| is(&row["id"], provider)).map(|row| row["state"].as_str()).collect();
    match (states.as_slice(), name) {
        ([], name) => Some(Lack::Cant(name)),
        (states, Some(name)) if states.iter().all(|state| matches!(state, Some("signedOut" | "ended"))) => Some(Lack::SignedOut(name)),
        (states, Some(name)) if states.iter().all(|state| *state == Some("notInstalled")) => Some(Lack::Missing(name)),
        _ => None,
    }
}

/// What happens where a choice can't be used, said for the computers that can't.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Instead {
    LastUsed,
    SubagentsUseTheirs,
    KuvoPicks,
}

impl Instead {
    fn words(self, at: &str, several: bool) -> String {
        match self {
            Self::LastUsed if several => format!("they use the one you used last{at}"),
            Self::LastUsed => format!("it uses the one you used last{at}"),
            Self::SubagentsUseTheirs => format!("subagents{at} use the session’s model"),
            Self::KuvoPicks => format!("Kuvo picks the model{at}"),
        }
    }
}

fn sentence(lacking: &[(&Offers, Lack)], instead: Instead) -> Option<String> {
    let (first, rest) = lacking.split_first()?;
    let at = if rest.is_empty() && first.0.here { " here" } else { " there" };
    let who = if rest.is_empty() {
        let name = first.0.name;
        match &first.1 {
            Lack::SignedOut(agent) => format!("{name} isn’t signed in to {agent}"),
            Lack::Missing(what) => format!("{name} doesn’t have {what}"),
            Lack::Cant(Some(agent)) => format!("{name} can’t use {agent}"),
            Lack::Cant(None) => format!("{name} can’t use it"),
        }
    } else {
        let names: Vec<_> = lacking.iter().map(|(each, _)| each.name).collect();
        let (last, others) = names.split_last()?;
        format!("{} and {last} can’t use it", others.join(", "))
    };
    Some(format!("{who}, so {}.", instead.words(at, !rest.is_empty())))
}

/// Which of `computers` (those that answer) can't use `model` ("provider/id"), and what happens
/// there. None where each can, or it isn't certain. Any of `everyone` can know its name.
pub fn cant_use_model(model: &str, computers: &[Offers], everyone: &[Offers], instead: Instead) -> Option<String> {
    sentence(&lacking(model, computers, everyone)?, instead)
}

/// Where `model` ("provider/id") runs, for whoever is about to pick it: none where every one of
/// `computers` has it, or as far as that's certain. One whose models aren't known is neither named
/// nor counted.
pub fn only_on(model: &str, computers: &[Offers]) -> Option<String> {
    let (provider, id) = split(model)?;
    if lacking(model, computers, computers)?.is_empty() {
        return None;
    }
    let names: Vec<_> = computers.iter().filter(|each| listed(each.offered, provider, id).is_some()).map(|each| each.name).collect();
    match names.as_slice() {
        [] => None,
        [one] => Some(format!("Only on {one}")),
        [one, other] => Some(format!("Only on {one}, {other}")),
        [one, more @ ..] => Some(format!("Only on {one} and {} more", more.len())),
    }
}

/// Those of `computers` that certainly can't use `model`, and why; none for what isn't a model.
fn lacking<'c, 'o>(model: &str, computers: &'c [Offers<'o>], everyone: &[Offers]) -> Option<Vec<(&'c Offers<'o>, Lack)>> {
    let (provider, id) = split(model)?;
    let side = computers.iter().find_map(|each| listed(each.offered, provider, id)?["side"].as_str());
    let title = model_name(model, everyone).unwrap_or(id);
    Some(computers.iter().filter_map(|each| {
        if listed(each.offered, provider, id).is_some() {
            return None;
        }
        let runs = list(each.offered, "models").any(|model| is(&model["providerID"], provider));
        let asked = list(each.offered, "listing").any(|id| is(id, provider));
        // (It runs the provider's others, all of them listed.)
        let lack = if runs { (!asked).then(|| Lack::Missing(title.to_owned())) } else { lacks(each.offered, provider, side, provider_name(provider, computers)) };
        Some((each, lack?))
    }).collect())
}

/// `names` as a sentence lists them.
pub(super) fn and(names: &[&str]) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, others)) => format!("{} and {last}", others.join(", ")),
    }
}

/// A plain line on a page, under its rows.
pub(super) fn line(id: String, words: String) -> Value {
    json!({ "id": id, "title": words, "kind": "status", "value": { "layout": "said" } })
}

/// What one of your computers has told of what a page shows of all of them.
#[derive(Clone, Copy, Debug)]
pub(super) struct Telling<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub standing: Standing<'a>,
    pub known: bool,
}

/// What a page says of it, for one computer and for several.
pub(super) struct NotTold {
    pub unknown: [&'static str; 2],
    /// Before "here once it updates".
    pub shows: [&'static str; 2],
}

/// A line for the computers being asked, for those that don't answer and for those too old to tell.
pub(super) fn not_told(computers: &[Telling], words: &NotTold) -> Vec<Value> {
    let names = |of: &[&Telling]| and(&of.iter().map(|computer| in_words(computer.name)).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
    let several = |of: &[&Telling]| usize::from(of.len() != 1);
    let standing = |is: Standing| computers.iter().filter(|computer| computer.standing == is).collect::<Vec<_>>();
    let mut lines = Vec::new();
    let checking = standing(Standing::Checking);
    if !checking.is_empty() {
        let mut row = line("checking".into(), format!("Checking {}…", names(&checking)));
        row["value"]["busy"] = true.into();
        lines.push(row);
    }
    // (Computers silent since the same moment share a line.)
    let mut away: Vec<(Option<&str>, bool, Vec<&Telling>)> = Vec::new();
    for computer in computers {
        let Standing::Away(was) = computer.standing else { continue };
        match away.iter_mut().find(|(at, known, _)| *at == was && *known == computer.known) {
            Some((_, _, together)) => together.push(computer),
            None => away.push((was, computer.known, vec![computer])),
        }
    }
    for (was, known, together) in away {
        let verb = ["isn’t", "aren’t"][several(&together)];
        let rest = match (known, was) {
            (true, Some(was)) => format!("This is how it was {was}."),
            (true, None) => "This is how it was before.".into(),
            (false, _) => words.unknown[several(&together)].into(),
        };
        lines.push(line(format!("away-{}", together[0].id), format!("{} {verb} answering. {rest}", names(&together))));
    }
    let older = standing(Standing::Older);
    if !older.is_empty() {
        let updates = ["it updates", "they update"][several(&older)];
        lines.push(line("older".into(), format!("{} {} here once {updates}.", names(&older), words.shows[several(&older)])));
    }
    lines
}

/// Computers whose Kuvo is too old to take the choices: they keep `theirs` ("choices").
pub fn older(names: &[&str], theirs: &str) -> Option<Value> {
    let words = match names {
        [] => return None,
        [one] => format!("{one} keeps its own {theirs} until it updates."),
        many => format!("{} keep their own {theirs} until they update.", and(many)),
    };
    Some(json!({ "words": words, "tone": "quiet" }))
}

/// A choice a computer had of its own: what it's for ("branch prefix"), what it was ("“lab/”", none
/// where that can't be read any more), and whether those words say what it's for by themselves.
#[derive(Clone, Debug, PartialEq)]
pub struct Had {
    pub what: &'static str,
    pub value: Option<String>,
    pub says_it_all: bool,
}

/// Said once on a computer's page: what was chosen there before the setup's choices counted there
/// too, with a way to use it on every computer instead.
pub fn before(title: &str, had: &[Had]) -> Value {
    let few = had.len() <= 2;
    let whats: Vec<_> = had.iter().map(|each| each.what).collect();
    let own = if few { format!("its own {}", and(&whats)) } else { format!("{} choices of its own", had.len()) };
    // (The title names one or two.)
    let values: Option<Vec<_>> = had.iter().map(|each| {
        let value = each.value.clone()?;
        Some(if few || each.says_it_all { value } else { format!("{value} as {}", each.what) })
    }).collect();
    let mut actions = vec![json!({ "id": "seen", "title": "OK" })];
    let mut line = "Every computer uses the same now.".to_owned();
    if let Some(values) = values {
        line = format!("It had {}. {line}", and(&values.iter().map(String::as_str).collect::<Vec<_>>()));
        actions.insert(0, json!({ "id": "use", "title": if had.len() == 1 { "Use It Everywhere" } else { "Use Them Everywhere" } }));
    }
    apart("before", vec![json!({ "id": "before", "title": format!("{title} had {own}"), "kind": "actions", "line": line, "actions": actions })])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offers(models: Value, more: Value) -> Value {
        let mut offered = json!({ "known": { "engine": true, "agents": true }, "models": models, "providers": [] });
        offered.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        offered
    }

    fn opus(provider: &str) -> Value {
        json!({ "providerID": provider, "id": "opus", "name": "Opus", "side": "agents", "aliases": [] })
    }

    #[test]
    fn a_model_says_where_it_runs_only_when_a_computer_certainly_lacks_it() {
        let mut sonnet = opus("claude-code");
        sonnet["id"] = json!("sonnet");
        let has = offers(json!([opus("claude-code")]), json!({}));
        let lacks = offers(json!([sonnet]), json!({}));
        let unknown = json!({ "known": { "engine": false, "agents": false } });
        let said = |others: &[(&'static str, &Value)]| {
            let mac = Offers { name: "This Mac", here: true, offered: &has };
            let others = others.iter().map(|(name, offered)| Offers { name, here: false, offered });
            only_on("claude-code/opus", &std::iter::once(mac).chain(others).collect::<Vec<_>>())
        };
        assert_eq!(said(&[]), None, "one computer alone");
        assert_eq!(said(&[("mini", &has)]), None);
        assert_eq!(said(&[("mini", &unknown)]), None);
        assert_eq!(said(&[("mini", &lacks)]).unwrap(), "Only on This Mac");
        assert_eq!(said(&[("mini", &lacks), ("old-mini", &has), ("studio", &unknown)]).unwrap(), "Only on This Mac, old-mini");
        assert_eq!(said(&[("mini", &lacks), ("old-mini", &has), ("studio", &has)]).unwrap(), "Only on This Mac and 2 more");
    }

    #[test]
    fn a_computer_that_cant_use_the_model_is_named_only_where_its_certain() {
        let mac = offers(json!([opus("claude-code@max")]), json!({ "providers": [{ "id": "claude-code@max", "name": "Claude Code · Max", "account": { "agentName": "Claude Code" } }] }));
        let said = |other: Value| {
            let both = [Offers { name: "This Mac", here: true, offered: &mac }, Offers { name: "mini", here: false, offered: &other }];
            // (Asked of the other one alone, its name is still the one it has on this Mac.)
            let said = cant_use_model("claude-code/opus", &both, &both, Instead::LastUsed);
            if said.as_ref().is_some_and(|said| said.contains("Opus")) {
                assert_eq!(cant_use_model("claude-code/opus", &both[1..], &both, Instead::LastUsed), said);
            }
            said
        };
        // Another account of the agent runs it.
        assert_eq!(said(offers(json!([opus("claude-code")]), json!({}))), None);
        assert_eq!(said(offers(json!([]), json!({ "unavailable": [{ "id": "claude-code", "state": "signedOut" }] }))).unwrap(), "mini isn’t signed in to Claude Code, so it uses the one you used last there.");
        assert_eq!(said(offers(json!([]), json!({ "unavailable": [{ "id": "claude-code", "state": "notInstalled" }] }))).unwrap(), "mini doesn’t have Claude Code, so it uses the one you used last there.");
        assert_eq!(said(offers(json!([]), json!({}))).unwrap(), "mini can’t use Claude Code, so it uses the one you used last there.");
        let mut sonnet = opus("claude-code");
        sonnet["id"] = json!("sonnet");
        assert_eq!(said(offers(json!([sonnet.clone()]), json!({}))).unwrap(), "mini doesn’t have Opus, so it uses the one you used last there.");
        // Not read yet, still being listed, or its account couldn't be asked just now.
        assert_eq!(said(offers(json!([]), json!({ "known": { "engine": true, "agents": false } }))), None);
        assert_eq!(said(offers(json!([sonnet]), json!({ "listing": ["claude-code"] }))), None);
        assert_eq!(said(offers(json!([]), json!({ "unavailable": [{ "id": "claude-code" }] }))), None);
    }

    #[test]
    fn several_that_cant_are_named_together_and_this_one_alone_as_here() {
        let none = offers(json!([]), json!({}));
        let at = |name, here| Offers { name, here, offered: &none };
        assert_eq!(cant_use_model("mistral/large", &[at("mini", false), at("devbox", false)], &[], Instead::LastUsed).unwrap(), "mini and devbox can’t use it, so they use the one you used last there.");
        assert_eq!(cant_use_model("mistral/large", &[at("This Mac", true)], &[], Instead::SubagentsUseTheirs).unwrap(), "This Mac can’t use it, so subagents here use the session’s model.");
        assert_eq!(cant_use_model("mistral/large", &[at("This Mac", true)], &[], Instead::KuvoPicks).unwrap(), "This Mac can’t use it, so Kuvo picks the model here.");
    }

    #[test]
    fn what_a_computer_had_is_said_in_words_and_can_be_used_everywhere() {
        let had = |what, value: Option<&str>, says_it_all| Had { what, value: value.map(str::to_owned), says_it_all };
        let row = |had: &[Had]| before("Lab", had)["rows"][0].clone();
        let actions = |row: &Value| row["actions"].as_array().unwrap().iter().map(|each| each["title"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        let (model, prefix, rules) = (had("default model", Some("Sonnet"), false), had("branch prefix", Some("“lab/”"), false), had("permissions", Some("2 rules for agents"), true));
        let one = row(std::slice::from_ref(&prefix));
        assert_eq!((&one["title"], &one["line"]), (&json!("Lab had its own branch prefix"), &json!("It had “lab/”. Every computer uses the same now.")));
        assert_eq!(actions(&one), ["Use It Everywhere", "OK"]);
        let two = row(&[model.clone(), prefix.clone()]);
        assert_eq!((&two["title"], &two["line"]), (&json!("Lab had its own default model and branch prefix"), &json!("It had Sonnet and “lab/”. Every computer uses the same now.")));
        let three = row(&[model.clone(), prefix, rules]);
        assert_eq!((&three["title"], &three["line"]), (&json!("Lab had 3 choices of its own"), &json!("It had Sonnet as default model, “lab/” as branch prefix and 2 rules for agents. Every computer uses the same now.")));
        assert_eq!(actions(&three), ["Use Them Everywhere", "OK"]);
        // What can't be read any more is neither said nor offered.
        let lost = row(&[model, had("branch prefix", None, false)]);
        assert_eq!((&lost["line"], actions(&lost)), (&json!("Every computer uses the same now."), vec!["OK".to_owned()]));
    }

    #[test]
    fn a_change_made_elsewhere_says_what_it_was_and_offers_it_again() {
        let mut row = json!({ "kind": "choice", "choices": [{ "id": "allow", "title": "Allow (Default)" }, { "id": "ask", "title": "Ask First" }] });
        let was = value_words(&row, &json!("allow"));
        changed(&mut row, "mini", "just now", was.as_deref(), Some(json!("allow")), Some(7));
        assert_eq!(row["said"], json!({ "words": "mini changed this just now. It was Allow.", "undo": { "title": "Undo", "value": "allow" }, "wordsChangeAt": 7 }));
        assert_eq!(value_words(&json!({ "kind": "text" }), &json!("")).as_deref(), Some("empty"));
        assert_eq!(value_words(&json!({ "kind": "text", "lines": { "min": 5 } }), &json!("Short.")), None);
        assert_eq!(value_words(&json!({ "kind": "switch" }), &json!(false)).as_deref(), Some("off"));
    }
}
