//! Accounts across all of a person's computers: what each tells of its own (`kuvo_peers`), this
//! one's as they are now, and what's done to an account carried out on each computer that has it.
use kuvo_agents::accounts::AgentKind;
use kuvo_peers::{lists::accounts::Told, memory_read::{Error, Kind, Read}};
use kuvo_protocol::settings_pages::every_account::{self as page, Computer, Standing};

use super::pages::{computer_title, said};
use super::*;

/// How long the page waits for another computer to say what's different after it was changed there.
const SETTLES: Duration = Duration::from_secs(5);

pub(super) fn standing<'a>(told: &Told, was: Option<&'a str>) -> Standing<'a> {
    standing_of(&told.origin.standing, told.older, told.checking || told.accounts.is_none(), was)
}

/// How a computer stands for what a page shows of all of them. `older`: its Kuvo doesn't tell it;
/// `checking`: it hasn't yet, or is reading it.
pub(super) fn standing_of<'a>(standing: &kuvo_peers::reach::Standing, older: bool, checking: bool, was: Option<&'a str>) -> Standing<'a> {
    if older {
        Standing::Older
    } else if standing.away() && standing.updating() != Some(true) {
        Standing::Away(was)
    } else if checking || standing.updating() == Some(true) {
        Standing::Checking
    } else {
        Standing::Answers
    }
}

fn rows(catalog: &Value, side: &str) -> Vec<Value> {
    catalog[side].as_array().cloned().unwrap_or_default()
}

pub async fn read(ctx: &Context) -> Value {
    let peers = &ctx.settings.peers;
    let (title, catalog) = tokio::join!(computer_title(ctx), model_settings::catalog(ctx));
    let (mut catalog, failed) = match catalog {
        Ok(catalog) => (catalog, None),
        Err(error) => (Value::Null, Some(said(error, "Accounts couldn’t be read.").await)),
    };
    let down = catalog["agentsDown"].take();
    let mut here_rows = rows(&catalog, "agents");
    if down.is_object() {
        for row in &mut here_rows {
            row["actions"] = json!([]);
        }
    }
    let here_apart = rows(&catalog, "engine");
    let engine = &catalog["engineDown"];
    let unread = failed.as_deref().or_else(|| engine["message"].as_str().filter(|_| engine["reason"] != "providersRefreshing"));
    let now = peers.now();
    let told = peers.view().accounts(now);
    let zone = jiff::tz::TimeZone::system();
    let was: Vec<Option<String>> = told.iter().map(|each| each.origin.standing.last_seen().map(|at| everywhere::when(at, now, &zone).0)).collect();
    let computers: Vec<Computer> = told.iter().zip(&was).map(|(told, was)| {
        let here = told.origin.here;
        let accounts = told.accounts.as_deref();
        Computer {
            id: &told.origin.computer.id,
            name: if here { &title } else { &told.origin.computer.name },
            here,
            rental: told.origin.rental,
            standing: if here { Standing::Answers } else { standing(told, was.as_deref()) },
            rows: if here { failed.is_none().then_some(&here_rows[..]) } else { accounts.map(|accounts| &accounts.rows[..]) },
            apart: if here { &here_apart } else { accounts.map_or(&[], |accounts| &accounts.apart[..]) },
            unread: if here { unread } else { accounts.and_then(|accounts| accounts.unread.as_deref()) },
            down: here && down.is_object(),
        }
    }).collect();
    stamped(page::page(&computers, &down))
}

/// One thing done to an account on one computer: `does` is an account action's id (`signOut`,
/// `disconnect`, `remove`, `rename`), `update` for its agent's program, or `install`, for the agent `service`.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
pub struct Change {
    #[serde(rename = "do")]
    pub does: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub side: String,
    #[serde(default)]
    pub service: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

pub async fn act(ctx: &Context, row: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    let id = action["id"].as_str().unwrap_or_default();
    if id == "startAgents" {
        return model_settings::act_account(ctx, row, action, values).await;
    }
    let told = ctx.settings.peers.view().accounts(ctx.settings.peers.now());
    let here = told.iter().find(|each| each.origin.here).map(|each| each.origin.computer.id.clone()).unwrap_or_default();
    // Installing an agent, on the way to signing in there.
    let installs = match id.split_once('@') {
        Some(("signIn", computer)) => Some((row["mark"].as_str().unwrap_or_default(), computer)),
        _ if id == "signIn" => Some((row["mark"].as_str().unwrap_or_default(), here.as_str())),
        _ => id.strip_prefix("add-").map(|service| (service, values["computer"].as_str().unwrap_or(&here))),
    };
    if let Some((service, computer)) = installs {
        let at = told.iter().find(|each| each.origin.computer.id == computer).ok_or_else(|| bad("Choose one of your computers."))?;
        let answer = change(ctx, at, Change { does: "install".into(), service: service.into(), ..Change::default() }).await?;
        if answer["accountAction"].is_object() {
            *ctx.next.lock().expect("what's next") = Some(json!({ "row": row["id"], "action": id, "accountAction": answer["accountAction"] }));
        }
        return Ok(());
    }
    let label = match id {
        "signOut" => None,
        "rename" => Some(values["label"].as_str().map(str::trim).filter(|label| !label.is_empty()).ok_or_else(|| bad("Give the account a name."))?),
        _ => return Err(no_action()),
    };
    let mut failed = Vec::new();
    let mut done = 0;
    for on in row["value"]["on"].as_array().into_iter().flatten() {
        let does = match label {
            Some(_) if on["rename"] == true => "rename",
            Some(_) => continue,
            None => match on["out"].as_str() {
                Some(out) => out,
                None => continue,
            },
        };
        // (One that doesn't answer keeps it: the person was told so before.)
        let Some(at) = told.iter().find(|each| on["computer"] == each.origin.computer.id.as_str() && (each.origin.here || standing(each, None) == Standing::Answers)) else { continue };
        let text = |key: &str| on[key].as_str().unwrap_or_default().to_owned();
        match change(ctx, at, Change { does: does.into(), account: text("account"), side: text("side"), service: String::new(), label: label.map(str::to_owned) }).await {
            Ok(_) => done += 1,
            Err(error) if told.len() < 2 => return Err(error),
            Err(error) => {
                let name = if at.origin.here { computer_title(ctx).await } else { at.origin.computer.name.clone() };
                failed.push(format!("{name}: {}", said(error, "it couldn’t be done.").await));
            }
        }
    }
    if !failed.is_empty() {
        return Err(refused(StatusCode::BAD_GATEWAY, format!("Not done on {}", failed.join(" "))));
    }
    if done == 0 {
        return Err(refused(StatusCode::CONFLICT, "None of the computers with this account is answering."));
    }
    Ok(())
}

/// `change` on the computer `at`: here, or there over the immediate lane. It's never kept for later.
pub(super) async fn change(ctx: &Context, at: &Told, change: Change) -> Result<Value, Refusal> {
    if at.origin.here {
        return here(ctx, &change, &computer_title(ctx).await, true).await;
    }
    let answer = ask(ctx, at, "accounts", &change.does, serde_json::to_value(&change).unwrap_or_default()).await?;
    // It tells its accounts anew: the page this answers with has them, where that's soon.
    let peers = &ctx.settings.peers;
    let mut changes = peers.clone();
    let differs = async {
        loop {
            let now = peers.view().accounts(peers.now());
            if now.iter().find(|each| each.origin.computer.id == at.origin.computer.id).is_none_or(|each| each.accounts != at.accounts) || changes.changed().await.is_err() {
                return;
            }
        }
    };
    let _ = tokio::time::timeout(SETTLES, differs).await;
    Ok(answer)
}

/// Asks the computer `at` to do `item` of `area` now, over the immediate lane.
pub(super) async fn ask(ctx: &Context, at: &Told, area: &str, item: &str, body: Value) -> Result<Value, Refusal> {
    let name = &at.origin.computer.name;
    // (Another computer is asked in this one's name: only for who's at this one.)
    if !matches!(ctx.asker().caller, kuvo_server::Caller::Local(_)) {
        return Err(refused(StatusCode::FORBIDDEN, format!("Do this in Kuvo Code on {name}.")));
    }
    let silent = || refused(StatusCode::SERVICE_UNAVAILABLE, format!("{name} isn’t answering."));
    let peer = kuvo_wire::keys::decode_exact(&at.origin.computer.id).ok_or_else(silent)?;
    let body = match body {
        Value::Object(body) => Some(body),
        _ => None,
    };
    let asked = ctx.settings.memory.request(peer, Read { area: Some(area.into()), item: item.into(), kind: Kind::SettingsChange, body }).await;
    let answer = asked.map_err(|error| match error {
        Error::Timeout => refused(StatusCode::GATEWAY_TIMEOUT, format!("{name} didn’t answer in time. Look here in a moment whether it was done.")),
        _ => silent(),
    })?;
    if !(200..300).contains(&answer.status) {
        return Err(Refusal::json(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY), answer.value));
    }
    Ok(answer.value)
}

/// `change` on this computer, to an account it has now and only as it offers. `asker_here`: whether
/// who asked is at this computer.
async fn here(ctx: &Context, change: &Change, name: &str, asker_here: bool) -> Result<Value, Refusal> {
    let gone = || refused(StatusCode::CONFLICT, "That account isn’t there any more.");
    // (OpenCode's providers are listed only where one of them is what's changed.)
    let listed = if change.side == "engine" {
        let catalog = model_settings::catalog(ctx).await?;
        rows(&catalog, "agents").into_iter().chain(rows(&catalog, "engine")).collect::<Vec<_>>()
    } else {
        model_settings::coding_agents(ctx).await?
    };
    let offers = |row: &Value, does: &str| row["actions"].as_array().into_iter().flatten().any(|action| action["id"] == does && (asker_here || action["here"] != true));
    let act = async |row: &Value| model_settings::act_account(ctx, &json!({ "value": { "id": row["id"] } }), &json!({ "id": change.does }), &json!({ "label": change.label })).await;
    if change.does != "install" {
        let row = listed.iter()
            .find(|row| row["id"] == change.account.as_str() && row["side"].as_str().unwrap_or("agents") == change.side)
            .ok_or_else(gone)?;
        if !matches!(change.does.as_str(), "signOut" | "disconnect" | "remove" | "rename" | "update") || !offers(row, &change.does) {
            return Err(gone());
        }
        act(row).await?;
        return Ok(json!({}));
    }
    let own = |listed: &[Value]| listed.iter().find(|row| row["side"] != "engine" && row["added"] != true && row["service"] == change.service.as_str()).cloned();
    let row = own(&listed).ok_or_else(|| missing("This computer can’t run that agent."))?;
    if offers(&row, "install") {
        act(&row).await?;
    }
    let rows = if change.service == AgentKind::OpenCode.name() {
        rows(&model_settings::catalog(ctx).await?, "agents")
    } else {
        model_settings::coding_agents(ctx).await?
    };
    let id = ctx.settings.peers.view().roster.local().id;
    let at = Computer { id: &id, name, here: asker_here, rental: false, standing: Standing::Answers, rows: Some(&rows), apart: &[], unread: None, down: false };
    Ok(json!({ "accountAction": page::sheet_after_install(&at, &change.service) }))
}

impl ArchiveHandle {
    /// What another of the person's computers asks to be done to an account here. Called only by the
    /// peer lane, which has verified its sender.
    pub async fn account_change(&self, dispatcher: Dispatcher, item: &str, body: Value) -> (u16, Value) {
        let answer = async {
            let change: Change = serde_json::from_value(body).ok().filter(|change: &Change| change.does == item).ok_or_else(|| bad("That isn't something it does."))?;
            let ctx = self.local_context(dispatcher);
            let _turn = ctx.settings.turns[Section::EveryAccount as usize].lock().await;
            let name = computer_title(&ctx).await;
            let answer = here(&ctx, &change, &name, false).await?;
            ctx.settings.changed.send_modify(|n| *n = n.wrapping_add(1));
            Ok::<_, Refusal>(answer)
        }.await;
        match answer {
            Ok(value) => (200, value),
            Err(error) => {
                let status = error.status().as_u16();
                (status, json!({ "message": said(error, "It couldn’t be done.").await }))
            }
        }
    }
}
