//! Permissions across all of a person's computers: how new sessions start (kept with each
//! computer's approvals, one choice for all and one's own), and your own rules (`permissions` in
//! its settings), both the setup's choices (`setup_choices`).
use std::collections::BTreeMap;

use kuvo_agents::accounts::AgentKind;
use kuvo_protocol::settings_pages::every_account::Standing;
use kuvo_protocol::settings_pages::permissions::{self as page, Agent, Asked, Computer, Counts, Now, Rules, Week};
use kuvo_setup::choices;
use kuvo_store::{asked, new_sessions};

use super::pages::{computer_title, damaged, said, settings_damaged};
use super::*;
use crate::setup_choices;

/// The coding agents set up on any of the computers, from what each lists.
pub(super) fn set_up(accounts: &[Option<&[Value]>]) -> Vec<AgentKind> {
    let has = |kind: AgentKind| accounts.iter().flatten().flat_map(|rows| rows.iter()).any(|row| {
        let service = row["service"].as_str().or_else(|| row["id"].as_str()).unwrap_or_default();
        row["side"] != "engine" && row["added"] != true && row["section"] != "addCodingAgent" && row["state"] != "notInstalled"
            && (service == kind.name() || service == kind.provider())
    });
    AgentKind::ALL.into_iter().filter(|kind| has(*kind)).collect()
}

/// How sessions start, as this computer has it: on every computer, and here where that's another.
struct Start {
    everywhere: Option<String>,
    here: Option<String>,
}

async fn start(ctx: &Context) -> Option<new_sessions::Start> {
    let home = ctx.settings.home.clone();
    let read = tokio::task::spawn_blocking(move || new_sessions::start(&home)).await.ok()?;
    read.inspect_err(|error| eprintln!("Kuvo could not read how sessions start: {error}")).ok()
}

/// What agents asked here this week, and whether something was stopped here a moment ago.
struct AskedHere {
    asked: io::Result<Vec<asked::Asked>>,
    stopped: Vec<(String, String, i64)>,
}

async fn asked_here(ctx: &Context) -> AskedHere {
    let home = ctx.settings.home.clone();
    let now = ctx.settings.peers.now();
    let read = tokio::task::spawn_blocking(move || Ok((asked::counted(&home, today(now))?, asked::just_stopped(&home, now)?))).await.map_err(io::Error::other).flatten();
    match read {
        Ok((asked, stopped)) => AskedHere { asked: Ok(asked), stopped },
        Err(error) => {
            eprintln!("Kuvo could not read what agents asked: {error}");
            AskedHere { asked: Err(error), stopped: Vec::new() }
        }
    }
}

fn today(now: i64) -> jiff::civil::Date {
    jiff::Timestamp::from_millisecond(now).unwrap_or_default().to_zoned(jiff::tz::TimeZone::system()).date()
}

/// How an agent names what a rule for `resource` is for.
fn name<'a>(action: &str, resource: &'a str) -> std::borrow::Cow<'a, str> {
    match action {
        "shell" => resource.strip_suffix(" *").unwrap_or(resource).into(),
        "external_directory" => format!("{resource}/*").into(),
        _ => resource.into(),
    }
}

/// What every computer counted (`told`), together: how often in the week up to `today`, where, and
/// what your own `rules` come to for it.
fn together<'a>(told: impl Iterator<Item = &'a asked::Asked>, today: jiff::civil::Date, rules: &[Value], stopped: &[(String, String, i64)], person: Option<&std::path::Path>) -> Vec<Asked> {
    let mut all: BTreeMap<(&str, &str), BTreeMap<Option<&str>, u64>> = BTreeMap::new();
    for each in told {
        *all.entry((each.action.as_str(), each.resource.as_str())).or_default().entry(each.project.as_deref()).or_default() += each.times(today);
    }
    for (action, resource, _) in stopped {
        all.entry((action.as_str(), resource.as_str())).or_default();
    }
    let rules = kuvo_store::session_rules::read(rules);
    let rules = kuvo_store::agent_rules::held(rules.iter().map(|rule| (rule.action.as_str(), rule.resource.as_str(), rule.effect.as_str())), person);
    all.into_iter().map(|((action, resource), places)| {
        let mut projects: Vec<(&str, u64)> = places.iter().filter_map(|(project, times)| Some(((*project)?, *times))).filter(|(_, times)| *times > 0).collect();
        projects.sort_by_key(|(_, times)| std::cmp::Reverse(*times));
        let effect = kuvo_store::agent_rules::said(&rules, person, action, &name(action, resource));
        Asked {
            action: action.to_owned(),
            resource: resource.to_owned(),
            times: places.values().sum(),
            projects: projects.into_iter().map(|(project, _)| project.to_owned()).collect(),
            elsewhere: places.get(&None).is_some_and(|times| *times > 0),
            now: match effect {
                None => Now::Still,
                Some(effect) => stopped.iter().find(|(each, of, _)| effect == "allow" && each == action && of == resource).map_or(Now::Settled, |(.., until)| Now::Stopped { until: *until }),
            },
        }
    }).collect()
}

pub async fn read(ctx: &Context) -> Value {
    let peers = &ctx.settings.peers;
    let (title, own_accounts, config, kept, asked_here) = tokio::join!(
        computer_title(ctx),
        model_settings::coding_agents(ctx),
        ctx.ask(Method::GET, "kuvo/config", None),
        start(ctx),
        asked_here(ctx),
    );
    // (Nothing chosen here holds until that file can be read: one card says so, for all of it.)
    if config.is_err() && let Some(card) = settings_damaged(ctx).await {
        return stamped(kuvo_protocol::settings_pages::page(page::SECTION, page::TITLE, vec![card]));
    }
    let own_accounts = own_accounts.ok();
    let (view, now) = (peers.view(), peers.now());
    let told = view.accounts(now);
    let accepted = ctx.settings.setup.choices();
    let home = ctx.settings.home.clone();
    let waiting = match &accepted {
        Some(_) => tokio::task::spawn_blocking(move || setup_choices::said(&home, kuvo_store::now_ms())).await.unwrap_or_default().waiting,
        None => Default::default(),
    };
    let runs = view.runs_on(now);
    let alone = accepted.is_none() || told.len() < 2;
    let mode = kept.map(|kept| {
        // (Alone, it's all one: what sessions start in here.)
        if alone { Start { everywhere: Some(kept.here().to_owned()), here: None } } else { Start { everywhere: kept.everywhere, here: kept.own } }
    });
    let own: Vec<Option<String>> = told.iter().map(|each| {
        if each.origin.here {
            return mode.as_ref().and_then(|mode| mode.here.clone());
        }
        let choice = choices::of_computer(choices::START, &each.origin.computer.id);
        let value = waiting.get(&choice).map(|waiting| &waiting.value).or_else(|| accepted.as_ref()?.fields.get(&choice))?;
        value.as_str().map(str::to_owned)
    }).collect();
    let computers: Vec<Computer> = told.iter().zip(&own).map(|(each, own)| {
        let id = &each.origin.computer.id;
        let choice = choices::of_computer(choices::START, id);
        let heard = runs.computers.iter().find(|each| each.computer.id == *id).and_then(|each| each.last_seen.as_ref()?.as_f64());
        // (One it hasn't been there to take.)
        let newer = accepted.as_ref().and_then(|accepted| accepted.made.get(&choice)).is_some_and(|made| made.by != *id && heard.is_none_or(|heard| made.at as f64 > heard));
        Computer {
            id,
            name: if each.origin.here { &title } else { &each.origin.computer.name },
            here: each.origin.here,
            own: own.as_deref(),
            older: !each.origin.here && kuvo_wire::keys::decode_exact(id).is_none_or(|key| everywhere::older(&view, &key, Section::Permissions)),
            waits: !each.origin.here && each.origin.standing.away() && (waiting.contains_key(&choice) || newer),
        }
    }).collect();
    // (Of one computer alone, or before the setup is heard, only what's here is certain.)
    let computers = if alone { &computers[..0] } else { &computers[..] };
    let accounts: Vec<Option<&[Value]>> = told.iter().map(|each| if each.origin.here { own_accounts.as_deref() } else { each.accounts.as_ref().map(|accounts| &accounts.rows[..]) }).collect();
    let agents = own_accounts.is_some().then(|| set_up(&accounts).into_iter().map(|kind| Agent { name: kind.display_name(), asks: kind.asks() }).collect::<Vec<_>>());
    let config = match config {
        Ok(config) => Ok(config),
        Err(error) => Err(said(error, "This computer’s settings didn’t answer.").await),
    };
    let rules = match &config {
        // (A file whose rules are no list isn't read at all.)
        Ok(config) => Rules::Are(config["permissions"].as_array().map(Vec::as_slice).unwrap_or_default()),
        Err(why) => Rules::Unread(why),
    };
    let agents = agents.as_deref();
    let asked_there = view.asked(now);
    let zone = jiff::tz::TimeZone::system();
    let was: Vec<Option<String>> = asked_there.iter().map(|each| each.origin.standing.last_seen().map(|at| everywhere::when(at, now, &zone).0)).collect();
    let mut counts = vec![Counts { id: "here", name: &title, standing: Standing::Answers, known: true, unread: asked_here.asked.is_err() }];
    counts.extend(asked_there.iter().zip(&was).map(|(each, was)| Counts {
        id: &each.origin.computer.id,
        name: &each.origin.computer.name,
        standing: every_account::standing_of(&each.origin.standing, each.older, each.week.is_none(), was.as_deref()),
        known: each.week.is_some(),
        unread: each.week.as_ref().is_some_and(|week| week.unread),
    }));
    let told = asked_here.asked.iter().flatten().chain(asked_there.iter().filter_map(|each| each.week.as_deref()).flat_map(|week| &week.asked));
    let own = match rules {
        Rules::Are(rules) => rules,
        Rules::Unread(_) => &[],
    };
    let asked = together(told, today(now), own, &asked_here.stopped, kuvo_os::platform::person_home().as_deref());
    let week = Week { asked: &asked, computers: &counts };
    let card = match &mode {
        Some(mode) => Ok(mode.everywhere.as_deref().unwrap_or(kuvo_protocol::approval::FIRST)),
        None => Err(damaged(ctx, &kuvo_store::settings_store::unread(&ctx.settings.home, kuvo_store::settings_store::APPROVAL), page::damaged).await),
    };
    let mut page = page::page(computers, card, rules, agents, &week);
    if !alone && let Some((_, only_here)) = choices::shared_rules(&json!(own)) {
        page::holds_only_here(&mut page, &only_here, &title);
    }
    stamped(page)
}

fn unsaved(error: impl std::fmt::Display) -> Refusal {
    refused(StatusCode::INTERNAL_SERVER_ERROR, format!("It couldn’t be saved: {error}"))
}

/// Sessions on the computer `key` start in `mode`; none: as on the others.
async fn start_on(ctx: &Context, key: &str, mode: Option<&str>) -> Result<(), Refusal> {
    let accepted = ctx.settings.setup.choices().ok_or_else(|| bad("That isn't something to change."))?;
    if key == accepted.own {
        return keep(ctx, mode.map(str::to_owned), |start, mode| start.own = mode).await;
    }
    let choice = choices::of_computer(choices::START, key);
    let value = json!(mode);
    if choices::checked(&choice, &value).is_none() || !ctx.settings.peers.view().roster.members.iter().any(|member| kuvo_wire::keys::encode(&member.key) == key) {
        return Err(bad("Choose one of your computers."));
    }
    setup_choices::choose_for(&ctx.settings.home, &ctx.settings.setup, &choice, value).await
}

async fn keep(ctx: &Context, mode: Option<String>, change: impl FnOnce(&mut new_sessions::Start, Option<String>) + Send + 'static) -> Result<(), Refusal> {
    let home = ctx.settings.home.clone();
    tokio::task::spawn_blocking(move || new_sessions::change_start(&home, |start| change(start, mode))).await.map_err(io::Error::other).flatten().map_err(unsaved)
}

/// The rule for `action` and `resource` comes to `effect` (none: it's gone), if it still comes to
/// `was` (none: whatever it is).
async fn change_rule(ctx: &Context, action: &str, resource: &str, effect: Option<&str>, was: Option<&Value>) -> Result<(), Refusal> {
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let before = &config["permissions"];
    let rules = before.as_array().map(Vec::as_slice).unwrap_or_default();
    if was.is_some_and(|was| page::effect(rules, action, resource) != was.as_str()) {
        return Err(stale(read(ctx).await));
    }
    let changed = page::with(rules, action, resource, effect);
    if changed == rules {
        return Ok(());
    }
    // (Only one more that allows something waits for room: removing one or making it stricter never does.)
    let value = if changed.is_empty() { Value::Null } else { json!(changed) };
    if effect == Some("allow") && changed.len() > rules.len() && choices::checked(choices::PERMISSIONS, &json!(changed.iter().filter(|rule| rule.is_object()).collect::<Vec<_>>())).is_none() {
        return Err(refused(StatusCode::CONFLICT, "There’s no room for another rule that allows something, so it wasn’t added. Remove one first."));
    }
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({ "changes": [{ "path": ["permissions"], "value": value, "was": before }] }))).await?;
    Ok(())
}

/// Takes away those of your rules that can't be read.
async fn remove_unreadable(ctx: &Context) -> Result<(), Refusal> {
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let before = &config["permissions"];
    let kept: Vec<&Value> = before.as_array().into_iter().flatten().filter(|rule| kuvo_store::session_rules::is_readable(rule)).collect();
    let value = if kept.is_empty() { Value::Null } else { json!(kept) };
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({ "changes": [{ "path": ["permissions"], "value": value, "was": before }] }))).await?;
    Ok(())
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let id = at["id"].as_str().unwrap_or_default();
    let picked = value.as_str().filter(|picked| at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *picked)))
        .ok_or_else(|| bad("Pick one of its choices."))?;
    if id == page::START {
        let peers = &ctx.settings.peers;
        let alone = ctx.settings.setup.choices().is_none() || peers.view().accounts(peers.now()).len() < 2;
        return keep(ctx, Some(picked.to_owned()), move |start, mode| {
            start.everywhere = mode;
            if alone {
                start.own = None;
            }
        }).await;
    }
    if let Some(key) = id.strip_prefix("start:") {
        return start_on(ctx, key, (picked != page::SAME).then_some(picked)).await;
    }
    let (action, resource) = page::rule_of(id).ok_or_else(|| bad("That isn't something to change."))?;
    change_rule(ctx, &action, &resource, (picked != page::REMOVE).then_some(picked), Some(&at["value"])).await
}

pub async fn act(ctx: &Context, row: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    match (row["id"].as_str(), action["id"].as_str()) {
        (Some(page::DIFFERENT), Some(id)) => {
            let key = id.strip_prefix("on-").ok_or_else(no_action)?;
            // It starts as the others do, and is changed from there.
            let mode = start(ctx).await.ok_or_else(|| unsaved("how sessions start couldn’t be read"))?;
            start_on(ctx, key, Some(mode.everywhere.as_deref().unwrap_or(kuvo_protocol::approval::FIRST))).await
        }
        (Some(page::UNREADABLE), Some(page::REMOVE)) => remove_unreadable(ctx).await,
        (Some(page::ADD), Some(page::ADD)) => {
            let does = values["does"].as_str().unwrap_or_default();
            let field = format!("which-{does}");
            let effect = values["effect"].as_str().filter(|effect| page::EFFECTS.iter().any(|(id, _)| id == effect)).ok_or_else(|| bad("Pick one of its choices."))?;
            if !action["form"]["fields"].as_array().is_some_and(|fields| fields.iter().any(|each| each["id"] == field.as_str())) {
                return Err(bad("Pick one of its choices."));
            }
            let resource = page::typed(does, values[&field].as_str().unwrap_or_default())
                .map_err(|words| Refusal::json(StatusCode::BAD_REQUEST, json!({ "message": words, "fields": [{ "id": field, "words": words, "tone": "warning" }] })))?;
            change_rule(ctx, does, &resource, Some(effect), None).await
        }
        (Some(id), Some(does @ (page::STOP | page::UNDO))) => {
            let (what, resource) = page::asked_of(id).ok_or_else(no_action)?;
            let stops = does == page::STOP;
            // (A folder's rule is for what's in it, as one typed is.)
            change_rule(ctx, &what, &resource, stops.then_some("allow"), None).await?;
            let (home, at) = (ctx.settings.home.clone(), stops.then(|| ctx.settings.peers.now()));
            let noted = tokio::task::spawn_blocking(move || asked::note_stopped(&home, &what, &resource, at)).await.map_err(io::Error::other).flatten();
            // (Only the way back beside it is lost: the rule itself is kept, and is in the list below.)
            if let Err(error) = noted {
                eprintln!("Kuvo could not note what isn't asked any more: {error}");
            }
            Ok(())
        }
        _ => Err(no_action()),
    }
}

/// Whether the sheet that adds a rule can be sent. (An empty one says nothing: it's being filled in.)
pub fn check(values: &Value) -> Value {
    let does = values["does"].as_str().unwrap_or_default();
    json!({ "fields": [], "ready": page::typed(does, values[format!("which-{does}")].as_str().unwrap_or_default()).is_ok() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_agents_set_up_on_any_computer_count() {
        let here = [json!({ "service": "claude", "side": "agents", "state": "signedIn" }), json!({ "service": "codex", "side": "agents", "state": "notInstalled" })];
        let there = [json!({ "service": "cursor", "side": "agents", "state": "signedOut" })];
        assert_eq!(set_up(&[Some(&here[..]), Some(&there[..]), None]), [AgentKind::Claude, AgentKind::Cursor]);
    }

    fn counted(action: &str, resource: &str, project: Option<&str>, day: &str, times: u64) -> asked::Asked {
        asked::Asked { action: action.into(), resource: resource.into(), project: project.map(str::to_owned), days: [(day.to_owned(), times)].into() }
    }

    #[test]
    fn what_every_computer_counted_is_one_week_and_a_rule_of_yours_settles_it() {
        let today = jiff::civil::date(2026, 12, 24);
        let here = [
            counted("shell", "npm test *", Some("web-shop"), "2026-12-24", 3),
            counted("shell", "git push *", Some("web-shop"), "2026-12-24", 9),
            counted("shell", "npm test *", Some("old-shop"), "2026-12-17", 40),
            counted("external_directory", "~/Documents", None, "2026-12-24", 2),
            counted("external_directory", "/srv/data", None, "2026-12-24", 2),
            counted("webfetch", "docs.rs", None, "2026-12-24", 2),
            counted("edit", "*", None, "2026-12-24", 2),
        ];
        let there = [counted("shell", "npm test *", Some("newsletter"), "2026-12-20", 5), counted("shell", "npm test *", None, "2026-12-20", 1)];
        let rules = [
            json!({ "action": "shell", "resource": "git *", "effect": "ask" }),
            json!({ "action": "external_directory", "resource": "/Users/sam/Documents", "effect": "allow" }),
            json!({ "action": "webfetch", "resource": "docs.rs", "effect": "allow" }),
            json!({ "action": "edit", "resource": "*.lock", "effect": "deny" }),
        ];
        let stopped = [("webfetch".to_owned(), "docs.rs".to_owned(), 7)];
        let all = together(here.iter().chain(&there), today, &rules, &stopped, Some(std::path::Path::new("/Users/sam")));
        let of = |resource: &str| all.iter().find(|each| each.resource == resource).unwrap();
        let tests = of("npm test *");
        assert_eq!((tests.times, &tests.projects[..], tests.elsewhere), (9, &["newsletter".to_owned(), "web-shop".to_owned()][..], true), "eight days ago isn't this week");
        let now = ["npm test *", "git push *", "~/Documents", "/srv/data", "docs.rs", "*"].map(|resource| of(resource).now);
        assert_eq!(now, [Now::Still, Now::Settled, Now::Settled, Now::Still, Now::Stopped { until: 7 }, Now::Still]);
        let undone = together(here.iter(), today, &[], &stopped, None);
        assert_eq!(undone.iter().find(|each| each.resource == "docs.rs").unwrap().now, Now::Still, "its rule was taken away below");
    }
}
