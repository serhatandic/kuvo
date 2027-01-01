//! Accounts across all of a person's computers: what each tells of its own (`kuvo_peers`), this
//! one's as they are now, and what's done to an account carried out on each computer that has it.
use kuvo_agents::accounts::AgentKind;
use serde::Deserialize;
use kuvo_peers::{lists::accounts::Told, memory_read::{Error, Kind, Read}};
use kuvo_protocol::settings_pages::every_account::{self as page, Computer, Standing};

use super::pages::{computer_title, said};
use super::*;

/// How long the page waits for another computer to say what's different after it was changed there.
const SETTLES: Duration = Duration::from_secs(5);

pub(super) fn standing<'a>(told: &Told, was: Option<&'a str>) -> Standing<'a> {
    let reach = if told.origin.rental && told.origin.standing.away() {
        &kuvo_peers::reach::Standing::Live
    } else { &told.origin.standing };
    standing_of(reach, told.older, told.checking || told.accounts.is_none(), was)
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

/// A merged row's id can change with the login or name. Keep the targets of recent
/// revisions so a page change can wait for just that account, and can distinguish a
/// sign-out that already happened from a renamed or replaced row. Never authorizes a write.
#[derive(Default)]
pub(super) struct Recent(std::sync::Mutex<std::collections::VecDeque<Seen>>);

struct Seen {
    id: String,
    revision: String,
    rename: Option<String>,
    targets: Vec<Target>,
}

#[derive(Clone, serde::Deserialize)]
pub(super) struct Target {
    #[serde(default)]
    pub here: bool,
    #[serde(default)]
    computer: String,
    pub account: String,
    pub side: String,
    out: Option<String>,
}

impl Recent {
    pub(super) fn remember(&self, page: &mut Value) {
        let mut recent = self.0.lock().expect("account rows");
        for row in kuvo_protocol::settings_pages::rows_mut(page) {
            let (Some(id), Some(was)) = (row["id"].as_str(), row["revision"].as_str()) else { continue };
            let value = &row["value"];
            let targets = if let Some(on) = value["on"].as_array() {
                let Ok(targets) = on.iter().map(Target::deserialize).collect::<Result<Vec<_>, _>>() else { continue };
                targets
            } else if let (Some(account), Some(side)) = (value["id"].as_str(), value["side"].as_str()) {
                // The single-computer Accounts page has just one target per row.
                let out = ["disconnect", "signOut", "remove"].into_iter().find(|id| find_action(row, id).is_some());
                vec![Target { here: true, computer: String::new(), account: account.into(), side: side.into(), out: out.map(str::to_owned) }]
            } else {
                continue;
            };
            if recent.iter().any(|seen| seen.id == id && seen.revision == was) { continue; }
            let rename = find_action(row, "rename").and_then(|action| action["form"]["revision"].as_str()).map(str::to_owned);
            if recent.len() == 256 { recent.pop_front(); }
            recent.push_back(Seen { id: id.into(), revision: was.into(), rename, targets });
        }
    }

    pub(super) fn targets(&self, id: &str, action: &str, was: &Value) -> Option<Vec<Target>> {
        let was = was.as_str()?;
        let recent = self.0.lock().expect("account rows");
        let seen = recent.iter().rev().find(|seen| seen.id == id && if action == "rename" {
            seen.rename.as_deref() == Some(was)
        } else {
            seen.revision == was
        })?;
        Some(seen.targets.clone())
    }
}

pub(super) fn already_out(ctx: &Context, on: &[Target], action: &str, page: &Value) -> Result<bool, Refusal> {
    let peers = &ctx.settings.peers;
    let told = peers.view().accounts(peers.now());
    let mut checked = false;
    for target in on {
        let Some(out) = &target.out else { continue };
        if action != "signOut" && action != out { return Ok(false); }
        let present = if target.here {
            let catalog = ctx.checked_accounts.as_ref().ok_or_else(model_settings::reading)?;
            let change = Change { does: out.clone(), account: target.account.clone(), side: target.side.clone(), ..Change::default() };
            change.target(catalog, true)?.is_some()
        } else {
            let Some(at) = told.iter().find(|at| target.computer == at.origin.computer.id) else { return Ok(false) };
            let Some(accounts) = &at.accounts else { return Err(model_settings::reading()) };
            if standing(at, None) != Standing::Answers || (target.side == "engine" && accounts.unread.is_some()) {
                return Err(model_settings::reading());
            }
            let row = accounts.rows.iter().chain(&accounts.apart).find(|row| {
                row["id"] == target.account.as_str() && row["side"].as_str().unwrap_or("agents") == target.side
            });
            if row.is_some_and(model_settings::unchecked) { return Err(model_settings::reading()); }
            row.is_some_and(|row| row["state"] != "signedOut")
        };
        if present { return Err(stale(page.clone())); }
        checked = true;
    }
    Ok(checked)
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
    let mut page = stamped(page::page_at(&computers, &down, now.max(0) as u64));
    if !ctx.searching {
        ctx.settings.account_rows.remember(&mut page);
    }
    page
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
    // An unrelated update can arrive first. A successful rename promises the new
    // name on the very next read. Other actions still refresh on a best-effort basis.
    let peers = &ctx.settings.peers;
    let mut changes = peers.watch();
    let rename = change.does == "rename";
    let settled = async {
        loop {
            let now = peers.view().accounts(peers.now());
            let current = now.iter().find(|each| each.origin.computer.id == at.origin.computer.id);
            let ready = if rename {
                current.is_some_and(|each| standing(each, None) == Standing::Answers
                    && each.accounts.as_deref().is_some_and(|accounts| change.renamed(accounts)))
            } else {
                current.is_none_or(|each| each.accounts != at.accounts)
            };
            if ready { return true; }
            if changes.changed().await.is_err() { return false; }
        }
    };
    if !tokio::time::timeout(SETTLES, settled).await.unwrap_or(false) && rename {
        return Err(refused(StatusCode::GATEWAY_TIMEOUT, "Couldn’t confirm the new name. Check Accounts again."));
    }
    Ok(answer)
}

/// Asks the computer `at` to do `item` of `area` now, over the immediate lane.
pub(super) async fn ask(ctx: &Context, at: &Told, area: &str, item: &str, body: Value) -> Result<Value, Refusal> {
    let name = &at.origin.computer.name;
    // (Another computer is asked in this one's name: only for who's at this one.)
    if !matches!(ctx.asker().caller, kuvo_server::Caller::Local(_)) {
        return Err(refused(StatusCode::FORBIDDEN, format!("Do this in Kuvo on {name}.")));
    }
    let silent = || refused(StatusCode::SERVICE_UNAVAILABLE, format!("{name} isn’t answering."));
    let peer = kuvo_wire::keys::decode_exact(&at.origin.computer.id).ok_or_else(silent)?;
    let body = match body {
        Value::Object(body) => Some(body),
        _ => None,
    };
    let asked = ctx.settings.memory.request(peer, Read { area: Some(area.into()), item: item.into(), kind: Kind::SettingsChange, body }).await;
    let answer = asked.map_err(|error| match error {
        Error::Wake(failed) => failed.into(),
        Error::Timeout => refused(StatusCode::GATEWAY_TIMEOUT, format!("{name} didn’t answer in time. Look here in a moment whether it was done.")),
        _ => silent(),
    })?;
    if !(200..300).contains(&answer.status) {
        return Err(Refusal::json(StatusCode::from_u16(answer.status).unwrap_or(StatusCode::BAD_GATEWAY), answer.value));
    }
    Ok(answer.value)
}

fn offers(row: &Value, does: &str, here: bool) -> bool {
    row["actions"].as_array().into_iter().flatten().any(|action| action["id"] == does && (here || action["here"] != true))
}

impl Change {
    fn renamed(&self, accounts: &kuvo_peers::lists::accounts::Accounts) -> bool {
        let Some(label) = self.label.as_deref() else { return false };
        accounts.rows.iter().chain(&accounts.apart).any(|row| {
            row["id"] == self.account.as_str() && row["side"].as_str().unwrap_or("agents") == self.side
                && !model_settings::unchecked(row) && row["metadata"]["accountLabel"] == label
        })
    }

    fn known(&self) -> Result<(), Refusal> {
        match self.does.as_str() {
            "install" if !self.service.is_empty() => Ok(()),
            "signOut" | "disconnect" | "remove" | "rename" | "update"
                if !self.account.is_empty() && matches!(self.side.as_str(), "engine" | "agents") => Ok(()),
            _ => Err(bad("This computer doesn’t recognize that account action.")),
        }
    }

    /// None means already signed out or already installed. Never infer that from a partial list.
    fn target<'a>(&self, catalog: &'a Value, here: bool) -> Result<Option<&'a Value>, Refusal> {
        let installing = self.does == "install";
        let engine = self.side == "engine";
        model_settings::check_side(catalog, "agents")?;
        if engine {
            model_settings::check_side(catalog, "engine")?;
        }
        let rows = |key: &str| catalog[key].as_array().into_iter().flatten();
        let found = rows("agents").chain(rows("engine")).find(|row| {
            if installing {
                row["side"] != "engine" && row["added"] != true && row["service"] == self.service.as_str()
            } else {
                row["id"] == self.account.as_str() && row["side"].as_str().unwrap_or("agents") == self.side
            }
        });
        let Some(row) = found else {
            if installing {
                return Err(missing("This computer can’t run that agent."));
            }
            if engine && rows("agents").any(|row| row["service"] == AgentKind::OpenCode.name()
                && row["side"] != "engine" && (row["section"] == "addCodingAgent" || row["state"] == "notInstalled"))
            {
                return Err(refused(StatusCode::CONFLICT, "OpenCode isn’t installed here to check this account."));
            }
            if matches!((self.side.as_str(), self.does.as_str()), ("engine", "disconnect") | ("agents", "signOut" | "remove")) {
                return Ok(None);
            }
            return Err(refused(StatusCode::CONFLICT, "That account isn’t there any more."));
        };
        if model_settings::unchecked(row) {
            return Err(model_settings::reading());
        }
        if offers(row, &self.does, here) {
            return Ok(Some(row));
        }
        if (installing && row["state"] != "notInstalled" && row["section"] != "addCodingAgent")
            || (row["state"] == "signedOut" && matches!(self.does.as_str(), "signOut" | "disconnect"))
            || (self.does == "remove" && row["section"] == "addCodingAgent")
        {
            return Ok(None);
        }
        Err(refused(StatusCode::CONFLICT, "That action isn’t available for this account."))
    }
}

/// Check and act on the computer that owns the account. A local change already checked the
/// revision against this same read. A request from another computer carries only the action.
async fn here(ctx: &Context, change: &Change, name: &str, asker_here: bool) -> Result<Value, Refusal> {
    change.known()?;
    let advertised = if asker_here || matches!(change.does.as_str(), "install" | "update") {
        None
    } else {
        let peers = &ctx.settings.peers;
        peers.view().accounts(peers.now()).into_iter().find(|at| at.origin.here).and_then(|at| at.accounts)
    };
    let read;
    let catalog = match ctx.checked_accounts.as_deref() {
        Some(checked) => checked,
        None => {
            let account = if change.does == "install" { &change.service } else { &change.account };
            read = model_settings::confirm(ctx, change.side == "engine", Some(account.clone())).await?;
            &read
        }
    };
    if let Some(row) = change.target(catalog, asker_here)? {
        // A provider or an agent's default slot can now hold a different sign-in than
        // the one advertised before discovery started. Don't act on its replacement.
        if let Some(before) = advertised.as_ref().and_then(|accounts| accounts.rows.iter().chain(&accounts.apart)
            .find(|old| old["id"] == row["id"] && old["side"] == row["side"]))
            && before["state"] == "signedIn" && row["state"] == "signedIn"
            && (before["metadata"]["accountName"] != row["metadata"]["accountName"] || before["line"] != row["line"])
        {
            return Err(refused(StatusCode::CONFLICT, "The sign-in changed. Check Accounts and try again."));
        }
        model_settings::act_account(ctx, &json!({ "value": { "id": row["id"] } }), &json!({ "id": change.does }), &json!({ "label": change.label })).await?;
    } else if change.does != "install" && let Some(feed) = &ctx.settings.agent_feed {
        // The peer still saw this account. Reconcile the sign-in list even though there was
        // nothing left to delete (the ordinary change notification won't fire).
        feed.emit("integration.updated", json!({ "integrationID": change.account }));
    }
    if change.does != "install" {
        return Ok(json!({}));
    }
    let providers = change.service == AgentKind::OpenCode.name();
    let after = model_settings::confirm(ctx, providers, (!providers).then(|| change.service.clone())).await?;
    model_settings::check_side(&after, "agents")?;
    if providers {
        model_settings::check_side(&after, "engine")?;
    }
    let rows = rows(&after, "agents");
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_checked_name_of_this_account_confirms_a_rename() {
        let change = Change { does: "rename".into(), account: "second".into(), side: "agents".into(), label: Some("Work".into()), ..Change::default() };
        let mut accounts = kuvo_peers::lists::accounts::Accounts::default();
        accounts.rows = vec![
            json!({"id":"second", "metadata":{"accountLabel":"Old"}}),
            json!({"id":"first", "metadata":{"accountLabel":"Work"}}),
            json!({"id":"second", "side":"engine", "metadata":{"accountLabel":"Work"}}),
        ];
        assert!(!change.renamed(&accounts));
        accounts.rows[0]["metadata"] = json!({"unchecked":true, "accountLabel":"Work"});
        assert!(!change.renamed(&accounts));
        accounts.rows[0]["metadata"]["unchecked"] = json!(false);
        assert!(change.renamed(&accounts));
    }

    #[tokio::test]
    async fn only_a_confirmed_absence_can_complete_a_sign_out_without_acting() {
        let action = |does: &str| Change { does: does.into(), side: "agents".into(), account: "codex-cli@second".into(), ..Change::default() };
        let remove = action("remove");
        let mut catalog = json!({ "agents": [], "engine": [] });
        assert!(matches!(remove.target(&catalog, false), Ok(None)));
        let gone = action("rename").target(&catalog, false).err().unwrap();
        let unknown = action("future").known().err().unwrap();
        catalog["agentsDown"] = json!({ "reason": "timedOut" });
        assert_eq!(remove.target(&catalog, false).err().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        catalog["agentsDown"] = Value::Null;
        catalog["agents"] = json!([{ "id": remove.account, "state": "signedIn", "actions": [{ "id": "remove", "here": true }] }]);
        let unavailable = remove.target(&catalog, false).err().unwrap();
        assert!(matches!(remove.target(&catalog, true), Ok(Some(_))));
        catalog["agents"][0]["metadata"] = json!({ "unchecked": true });
        assert_eq!(remove.target(&catalog, true).err().unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
        let mut reasons = std::collections::BTreeSet::new();
        for error in [gone, unknown, unavailable, model_settings::reading()] {
            assert!(reasons.insert(said(error, "").await));
        }
    }
}
