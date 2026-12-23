//! Permissions across all of a person's computers: how new sessions start (kept with each
//! computer's approvals, one choice for all and one's own), and your own rules (`permissions` in
//! its settings), both the setup's choices (`setup_choices`).
use kuvo_agents::accounts::AgentKind;
use kuvo_protocol::settings_pages::permissions::{self as page, Agent, Computer, Rules};
use kuvo_setup::choices;
use kuvo_store::new_sessions;

use super::pages::{computer_title, said};
use super::*;
use crate::setup_choices;

/// Which coding agents are set up on any of the computers, and what each asks.
fn agents(accounts: &[Option<&[Value]>]) -> Vec<Agent<'static>> {
    let has = |kind: AgentKind| accounts.iter().flatten().flat_map(|rows| rows.iter()).any(|row| {
        let service = row["service"].as_str().or_else(|| row["id"].as_str()).unwrap_or_default();
        row["side"] != "engine" && row["added"] != true && row["section"] != "addCodingAgent" && row["state"] != "notInstalled"
            && (service == kind.name() || service == kind.provider())
    });
    AgentKind::ALL.into_iter().filter(|kind| has(*kind)).map(|kind| Agent { name: kind.display_name(), asks: kind.asks() }).collect()
}

/// How sessions start, as this computer has it: on every computer, and here where that's another.
struct Start {
    everywhere: Option<String>,
    here: Option<String>,
}

async fn start(ctx: &Context) -> Option<new_sessions::Start> {
    let home = ctx.settings.home.clone();
    tokio::task::spawn_blocking(move || new_sessions::start(&home)).await.ok()?.ok()
}

pub async fn read(ctx: &Context) -> Value {
    let peers = &ctx.settings.peers;
    let (title, catalog, config, kept) = tokio::join!(
        computer_title(ctx),
        model_settings::catalog(ctx),
        ctx.ask(Method::GET, "kuvo/config", None),
        start(ctx),
    );
    let own_accounts = catalog.as_ref().ok().and_then(|catalog| catalog["agents"].as_array().cloned());
    let (view, now) = (peers.view(), peers.now());
    let told = view.accounts(now);
    let accepted = ctx.settings.setup.choices();
    let home = ctx.settings.home.clone();
    let waiting = match &accepted {
        Some(_) => tokio::task::spawn_blocking(move || setup_choices::said(&home, kuvo_store::now_ms())).await.unwrap_or_default().waiting,
        None => Default::default(),
    };
    let runs = view.runs_on(now);
    let mode = kept.map(|kept| {
        // (Alone, it's all one: what sessions start in here.)
        if accepted.is_none() { Start { everywhere: Some(kept.here().to_owned()), here: None } } else { Start { everywhere: kept.everywhere, here: kept.own } }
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
    let computers = if accepted.is_none() { &computers[..0] } else { &computers[..] };
    let accounts: Vec<Option<&[Value]>> = told.iter().map(|each| if each.origin.here { own_accounts.as_deref() } else { each.accounts.as_ref().map(|accounts| &accounts.rows[..]) }).collect();
    let agents = own_accounts.is_some().then(|| agents(&accounts));
    let config = match config {
        Ok(config) => Ok(config),
        Err(error) => Err(said(error, "This computer’s settings didn’t answer.").await),
    };
    let rules = match &config {
        Ok(config) => match &config["permissions"] {
            Value::Null => Rules::Are(&[]),
            Value::Array(rules) => Rules::Are(rules),
            _ => Rules::NotAList,
        },
        Err(why) => Rules::Unread(why),
    };
    let mode = mode.as_ref().map(|mode| mode.everywhere.as_deref().unwrap_or(kuvo_protocol::approval::FIRST));
    stamped(page::page(computers, mode, rules, agents.as_deref()))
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
    tokio::task::spawn_blocking(move || new_sessions::change_start(&home, |start| change(start, mode))).await.map_err(io::Error::other).flatten().map_err(unsaved)?;
    setup_choices::look();
    Ok(())
}

/// The rule for `action` and `resource` comes to `effect` (none: it's gone), if it still comes to
/// `was` (none: whatever it is).
async fn change_rule(ctx: &Context, action: &str, resource: &str, effect: Option<&str>, was: Option<&Value>) -> Result<(), Refusal> {
    let config = ctx.ask(Method::GET, "kuvo/config", None).await?;
    let before = &config["permissions"];
    if !before.is_null() && !before.is_array() {
        return Err(refused(StatusCode::FORBIDDEN, "The permissions in this computer’s settings file aren’t a list. Change them there."));
    }
    let rules = before.as_array().map(Vec::as_slice).unwrap_or_default();
    if was.is_some_and(|was| page::effect(rules, action, resource) != was.as_str()) {
        return Err(stale(read(ctx).await));
    }
    let changed = page::with(rules, action, resource, effect);
    if changed == rules {
        return Ok(());
    }
    let value = if changed.is_empty() { Value::Null } else { json!(changed) };
    if choices::checked(choices::PERMISSIONS, &value).is_none() {
        return Err(refused(StatusCode::CONFLICT, "There’s no room for another. Remove one first."));
    }
    ctx.ask(Method::PATCH, "kuvo/config", Some(json!({ "changes": [{ "path": ["permissions"], "value": value, "was": before }] }))).await?;
    setup_choices::look();
    Ok(())
}

pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    let id = at["id"].as_str().unwrap_or_default();
    let picked = value.as_str().filter(|picked| at["choices"].as_array().is_some_and(|choices| choices.iter().any(|choice| choice["id"] == *picked)))
        .ok_or_else(|| bad("Pick one of its choices."))?;
    if id == page::START {
        let alone = ctx.settings.setup.choices().is_none();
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
        let named: Vec<_> = agents(&[Some(&here), Some(&there), None]).iter().map(|agent| agent.name).collect();
        assert_eq!(named, [AgentKind::Claude.display_name(), AgentKind::Cursor.display_name()]);
    }
}
