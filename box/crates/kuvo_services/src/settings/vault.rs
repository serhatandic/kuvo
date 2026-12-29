//! The vault page contains metadata and masked form fields only. Its operations
//! run through the vault routes as the originally authenticated client.
use super::pages::computer_title;
use super::tabs::status;
use super::*;
use crate::vault::{Grant, How, Item, Kind, Who, site_of};
use kuvo_protocol::settings_pages::damaged;
use serde::Deserialize;
use serde_json::Map;
use std::collections::BTreeMap;

const CANT_CONFIRM: &str = "This needs Touch ID or your Mac’s password. Update Kuvo to do it here.";
const KINDS: [Kind; 4] = [Kind::Login, Kind::Key, Kind::File, Kind::Note];
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct State {
    made: bool,
    locked: bool,
    paused: bool,
    paused_bots: BTreeMap<String, String>,
    #[serde(default)]
    paused_items: BTreeMap<String, String>,
    agents: bool,
    #[serde(default)]
    tampered: bool,
    #[serde(default)]
    key_kept: Option<String>,
    #[serde(default)]
    key_account: Option<String>,
    #[serde(default)]
    locked_why: Option<String>,
}
#[derive(Deserialize)]
struct Facts {
    state: State,
    items: Vec<Item>,
    grants: Vec<Grant>,
    #[serde(default)]
    asks: Vec<Value>,
    #[serde(default)]
    activity: Vec<Value>,
    #[serde(default)]
    bots: Vec<Bot>,
    #[serde(default)]
    item_details: BTreeMap<String, Value>,
    #[serde(default)]
    grant_details: Vec<Value>,
    #[serde(default)]
    computer_key: Option<String>,
    #[serde(skip)]
    status: Vec<Value>,
    #[serde(skip)]
    bots_ready: bool,
    /// Why some bots may be missing from `bots`: another computer's that this one can't list yet.
    #[serde(skip)]
    bots_missing: Option<String>,
    /// This computer, as a title.
    #[serde(skip)]
    here: String,
}
impl Facts {
    /// The bots of the setup as `kuvo/bots` has them: this computer's, and what each other computer
    /// last told this one of its own (one that's away too).
    fn take_bots(&mut self, value: &Value, others: bool) {
        self.bots_ready = value["bots"].is_array();
        let list = |of: &str| value[of].as_array().into_iter().flatten().filter_map(|bot| serde_json::from_value::<Bot>(bot.clone()).ok()).collect::<Vec<_>>();
        self.bots = list("bots").into_iter().map(|bot| Bot { computer: None, ..bot })
            .chain(list("elsewhere").into_iter().filter(|bot| !bot.unfinished && !bot.unlisted)).collect();
        self.bots.sort_by_cached_key(|bot| (bot.name.to_lowercase(), bot.computer.as_deref().map(str::to_lowercase)));
        let unheard = value["pendingComputers"].as_array().into_iter().flatten().filter_map(|computer| computer["name"].as_str()).collect::<Vec<_>>();
        self.bots_missing = match unheard.as_slice() {
            [] => (others && !value["elsewhere"].is_array()).then(|| "The bots on your other computers can’t be listed right now.".into()),
            [one] => Some(format!("{one} hasn’t said yet which bots it has.")),
            [most @ .., last] => Some(format!("{} and {last} haven’t said yet which bots they have.", most.join(", "))),
        };
    }
    fn bot(&self, id: &str) -> Option<&Bot> {
        self.bots.iter().find(|bot| bot.id == id)
    }
    fn shares_its_name(&self, bot: &Bot) -> bool {
        self.bots.iter().any(|other| other.id != bot.id && other.name.to_lowercase() == bot.name.to_lowercase())
    }
    /// The computer a bot lives on, said beside its name: another one, or this one where a bot with
    /// the same name lives elsewhere.
    fn place(&self, bot: &Bot) -> Option<String> {
        bot.computer.clone().or_else(|| self.shares_its_name(bot).then(|| self.here.clone()))
    }
    /// The computer a bot lives on as a list says it, on every row once they're on several.
    fn row_place(&self, bot: &Bot) -> Option<String> {
        self.bots.iter().any(|bot| bot.computer.is_some()).then(|| bot.computer.clone().unwrap_or_else(|| self.here.clone()))
    }
    /// Every bot, once on the page: a form that offers them says only that it does (a who form's
    /// `rest`, an add sheet's `many.all`), and a client puts the two together.
    fn listed(&self) -> Value {
        json!(self.bots.iter().map(|bot| {
            let mut said = json!({"id":bot.id,"title":bot.name});
            if bot.look.is_some() { said["face"] = face(bot); }
            // (`line` beside its name, where that tells it apart; `place` on a list's every row.)
            if let Some(place) = self.place(bot) { said["line"] = json!(place); }
            if let Some(place) = self.row_place(bot) { said["place"] = json!(place); }
            if bot.computer.is_some() { said["elsewhere"] = json!(true); }
            said
        }).collect::<Vec<_>>())
    }
    /// A bot's name where it stands alone: with its computer only where another has the same name.
    fn called(&self, bot: &Bot) -> String {
        match self.place(bot).filter(|_| self.shares_its_name(bot)) {
            Some(place) => format!("{} ({place})", bot.name),
            None => bot.name.clone(),
        }
    }
}
#[derive(Deserialize)]
struct Bot {
    id: String,
    name: String,
    /// The computer it lives on, by name, where it isn't this one.
    #[serde(default)]
    computer: Option<String>,
    /// Its making never finished: it's there only to be deleted.
    #[serde(default)]
    unfinished: bool,
    /// No computer lists it any more: it's there only for an edit that's held for it.
    #[serde(default)]
    unlisted: bool,
    /// How it looks (`{color, shape, face}`), drawn as its face beside its name.
    #[serde(default)]
    look: Option<Value>,
}
/// A bot's face as a row or a choice carries it: its id and its look.
fn face(bot: &Bot) -> Value {
    let mut face = json!({"bot":bot.id});
    if let Some(look) = bot.look.as_ref().and_then(Value::as_object) {
        for (key, value) in look { face[key] = value.clone(); }
    }
    face
}
/// A write rechecks its own dependencies, independent of the tab's background reads.
#[derive(Clone)]
pub(super) struct Needs {
    edit: Option<String>,
    bots: bool,
    computers: bool,
    /// Whether there are other computers, for what's said where their bots can't be read.
    others: bool,
    asks: bool,
}
impl Needs {
    pub(super) fn for_row(row: &str, action: Option<&str>, values: &Value) -> Self {
        let asks = row.starts_with("ask-");
        Self {
            // (Kept only here from now on, an edit says whom that takes it from.)
            bots: values["who"] == "some" || matches!(action, Some("who" | "delete")) || asks || (action == Some("edit") && values["onlyHere"] == true),
            edit: row.strip_prefix("item-").filter(|_| action == Some("edit")).map(str::to_owned),
            computers: row.starts_with("item-"),
            others: values["who"] == "some",
            asks,
        }
    }
}

async fn facts(ctx: &Context, activity: bool) -> Result<Facts, Refusal> {
    let raw = ctx.primary("kuvo/vault").await?;
    let mut known: Facts = serde_json::from_value(raw.clone()).map_err(|e| refused(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    known.item_details =
        raw["items"].as_array().into_iter().flatten().filter_map(|item| Some((item["id"].as_str()?.into(), item.clone()))).collect();
    known.grant_details = raw["grants"].as_array().cloned().unwrap_or_default();
    known.items.sort_by_key(|i| i.name.to_lowercase());
    if known.state.locked {
        return Ok(known);
    }
    let mut needs = ctx.vault_action.clone().unwrap_or(Needs { edit: None, computers: true, others: true, bots: true, asks: true });
    // Editing a computer-local item must establish which computer owns it.
    if let Some(id) = needs.edit.as_deref() {
        needs.computers = known.items.iter().any(|i| i.id == id && i.only_on_computer.as_deref().is_some_and(|c| c != "here"));
    }
    let detail = |needed, path| async move { if needed { ctx.detail(path).await } else { None } };
    let (computers, asks, bots) =
        tokio::join!(detail(needs.computers || needs.others, "kuvo/computers"), detail(needs.asks, "kuvo/vault/asks"), detail(needs.bots, "kuvo/bots"));
    let mut take = |needed: bool, part: Option<Result<Value, String>>, id: &str, title: &str| -> Result<Option<Value>, Refusal> {
        if !needed {
            return Ok(None);
        }
        let problem = match part {
            Some(Ok(value)) => return Ok(Some(value)),
            Some(Err(why)) if ctx.vault_action.is_some() => return Err(refused(StatusCode::SERVICE_UNAVAILABLE, why)),
            Some(Err(why)) => Some(why),
            None => None,
        };
        known.status.push(status(id, title, problem.as_deref()));
        Ok(None)
    };
    // (Where they can't be read, there may be others.)
    let others = computers.as_ref().is_some_and(|read| read.as_ref().map_or(true, |value| value["computers"].as_array().is_none_or(|rows| rows.iter().any(|row| row["here"] != true))));
    let computers = take(needs.computers, computers, "vault-computers", "Computers")?;
    let waiting = take(needs.asks, asks, "vault-asks", "Requests")?;
    // (An edit only says which bots it takes the item from: it never waits for their list.)
    let bots = if needs.edit.is_some() { bots.and_then(Result::ok) } else { take(needs.bots, bots, "vault-bots", "Bots")? };
    if let Some(value) = computers {
        known.computer_key = value["computers"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|row| row["here"] == true)
            .and_then(|row| row["key"].as_str())
            .map(str::to_owned);
        if known.computer_key.is_none() {
            let why = "Kuvo couldn’t identify this computer.";
            if ctx.vault_action.is_some() {
                return Err(refused(StatusCode::SERVICE_UNAVAILABLE, why));
            }
            known.status.push(status("vault-computers", "Computers", Some(why)));
        }
    }
    if let Some(value) = bots {
        known.take_bots(&value, others);
    }
    if let Some(value) = waiting {
        known.asks = value["asks"].as_array().cloned().unwrap_or_default();
        if let Some(why) = value["unreadable"].as_str() {
            known.status.push(status("vault-asks", "Requests", Some(why)));
        }
    }
    if activity && known.state.made && ctx.vault_action.is_none() {
        if let Some(parts) = &ctx.parts {
            let client = ctx.vault_client.get().and_then(Option::as_ref).ok_or_else(no_action)?;
            for source in ctx.settings.vault.activity_sources(client) {
                let key = format!("activity-{}", source.key);
                let title = format!("Activity on {}", source.name);
                let Some(read) = source.read else {
                    let line = if source.standby {
                        "This computer is on standby. Its activity isn’t listed."
                    } else {
                        "This computer isn’t answering. Its activity isn’t listed."
                    };
                    known.status.push(json!({"id":key,"kind":"status","title":title,"line":line}));
                    continue;
                };
                match parts.part(&key, ctx.refresh, read) {
                    Some(Ok(Value::Array(entries))) => {
                        for mut entry in entries {
                            entry["computer"] = json!(source.name);
                            entry["computerKey"] = json!(source.key);
                            known.activity.push(entry);
                        }
                    }
                    Some(Err(why)) => known.status.push(status(&key, &title, Some(&why))),
                    _ => known.status.push(status(&key, &title, None)),
                }
            }
            known.activity.sort_by_key(|entry| std::cmp::Reverse(entry["at"].as_u64()));
            known.activity.truncate(50);
        } else {
            let lines = ctx.ask(Method::GET, "kuvo/vault/activity?limit=50", None).await?;
            known.activity = lines["entries"].as_array().cloned().unwrap_or_default();
            for (i, why) in lines["notes"].as_array().into_iter().flatten().filter_map(Value::as_str).enumerate() {
                known.status.push(json!({"id":format!("activity-note-{i}"),"kind":"status","title":why}));
            }
        }
    }
    Ok(known)
}

fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn kind_id(kind: Kind) -> &'static str {
    match kind {
        Kind::Login => "login",
        Kind::Key => "key",
        Kind::File => "file",
        Kind::Note => "note",
    }
}
fn kind_title(kind: Kind) -> &'static str {
    match kind {
        Kind::Login => "Sign-in",
        Kind::Key => "API Key",
        Kind::File => "File",
        Kind::Note => "Note",
    }
}
fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    chars
        .next()
        .map(|c| format!("{}{}", c.to_uppercase(), chars.as_str()))
        .unwrap_or_default()
}
async fn computer(ctx: &Context) -> String {
    let title = computer_title(ctx).await;
    super::pages::in_words(&title)
}
fn line(item: &Item) -> String {
    let mut parts = vec![kind_title(item.kind).to_owned()];
    match item.kind {
        Kind::Login => {
            parts.extend(item.username.clone());
            parts.extend(item.sites.first().cloned());
        }
        Kind::File => {
            if let Some(name) = item.file_name.as_ref().filter(|n| *n != &item.name) {
                parts.push(name.clone());
            }
        }
        Kind::Note => {
            if item.readable == Some(true) {
                parts.push("Bots may read it".into());
            }
        }
        Kind::Key => {
            if !item.sites.is_empty() {
                parts.push(item.sites.join(", "));
            } else if item.fields.len() > 1 {
                parts.push(item.fields.join(", "));
            }
        }
    }
    parts
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}
fn label(s: &str) -> String {
    s.split('_')
        .filter(|s| !s.is_empty())
        .map(capitalized)
        .collect::<Vec<_>>()
        .join(" ")
}
/// The action an integration token's row opens in place: its form only shows, and sends nothing.
const SHOW_TOKEN: &str = "show";

/// Whether `action` of the row `row` only shows an integration's token: nothing in its form can be
/// changed, so there's nothing to check (and a check's page, read quietly, lists no tokens).
pub(super) fn only_shows(row: &str, action: &str) -> bool {
    row.starts_with("integration-") && action == SHOW_TOKEN
}

/// What an integration token's row opens, over the Vault page: the token of that
/// integration on that computer, read by the vault's values route only when Show is pressed. Only
/// the app on the computer that keeps it can show it (`local_caller`, vault-08.md); anywhere else,
/// and for a sign-in, the field says why not, with nothing to read.
fn token_form(kept: &Value, local_caller: bool) -> Value {
    let (title, computer) = (text(&kept["title"]), text(&kept["computerName"]));
    let sign_in = kept["auth"] == "oauth";
    let mut field = json!({"id":"token","title":if sign_in {"Sign-in"} else {"Token"},"kind":"secret","multi":true,"mono":true,"placeholder":"••••••••",
        "can":{"why":"Change or remove it in Marketplace."}});
    if sign_in {
        field["line"] = json!(format!("You signed in through {title}. It isn’t a token you entered, so it isn’t shown."));
    } else if kept["here"] != true || !local_caller {
        field["line"] = json!(format!("Kept on {computer}, so it can’t be shown here."));
    } else if let Some(item) = kept["item"].as_str() {
        field["shows"] = json!({"route":format!("kuvo/vault/items/{item}/values"),"field":"token","reason":format!("show the token for {title}")});
    } else {
        field["line"] = json!("Its value couldn’t be read just now. Open it again in a moment.");
    }
    json!({"title":title,"line":format!("Kept on {computer}"),"submit":"Done","fields":[field]})
}

/// The fleet listing may be cached. Bind Show to the local Vault's current
/// item stamp on every verified page read, without reading any saved value.
async fn integration_rows(vault: &crate::vault::Resident, tokens: &[Value], local_caller: bool) -> Vec<Value> {
    let local_item = |token: &Value| local_caller && token["here"] == true && token["item"].is_string();
    let stamps = if tokens.iter().any(local_item) {
        vault.with_vault(|v| {
            if v.locked() { return Ok(BTreeMap::new()); }
            Ok(v.items()?.into_iter().filter(|item| item.integration_credential())
                .map(|item| (item.id, item.changed)).collect::<BTreeMap<_, _>>())
        }).await.unwrap_or_default()
    } else {
        BTreeMap::new()
    };
    tokens.iter().map(|token| {
        if !local_item(token) {
            return integration_row(token, local_caller);
        }
        let Some(stamp) = stamps.get(text(&token["item"])) else {
            // A cached item may be gone or no longer readable.
            let mut unavailable = token.clone();
            unavailable["item"] = Value::Null;
            return integration_row(&unavailable, local_caller);
        };
        let mut row = integration_row(token, local_caller);
        row["actions"][0]["itemChanged"] = json!(stamp);
        row
    }).collect()
}

/// One integration's token (or sign-in) on one computer (`kuvo/marketplace/tokens`): named for the
/// integration and the computer, its value hidden, opening its own sheet here (`token_form`).
/// Nothing here changes or deletes it: that's Integrations'.
/// COMPAT(2027-03-11): an app from before that sheet opens the integration's in Integrations, at
/// that computer's row (`integration`, `integrationComputer`). Goes when all supported peers,
/// clients and rollback releases use the replacement.
fn integration_row(kept: &Value, local_caller: bool) -> Value {
    let (app, computer) = (text(&kept["app"]), text(&kept["computer"]));
    let what = if kept["auth"] == "oauth" { "Sign-in" } else { "Token" };
    let mut line = format!("{} · {what} ••••••••", text(&kept["computerName"]));
    if kept["refused"] == true {
        line.push_str(&format!(" · {} refused it", text(&kept["title"])));
    }
    let mut row = json!({"id":format!("integration-{app}-{computer}"),"title":kept["title"],"line":line,"kind":"open","integration":app,"integrationComputer":computer,
        "badge":{"words":"Managed in Integrations","tone":"quiet"},
        "actions":[{"id":SHOW_TOKEN,"title":"Show…","form":token_form(kept, local_caller)}]});
    if kept["refused"] == true { row["tone"] = json!("warning"); }
    if let Some(logo) = kept["logo"].as_str() { row["logo"] = json!(logo); }
    row
}
/// Where a secret's kept value is read when you ask to see it, and what the system's check (Touch
/// ID, Windows Hello) says it's for: "show the password for Stripe".
fn show(item: &Item, field: &str) -> Value {
    let what = match field {
        "text" => "note".to_owned(),
        "private_key" => "private key".to_owned(),
        _ => label(field).to_lowercase(),
    };
    json!({"route":format!("kuvo/vault/items/{}/values",item.id),"field":field,"reason":format!("show the {what} for {}",item.name)})
}

/// A value is shown only by the app on the computer that keeps it (vault-08.md): from another
/// computer's app, a shared item's is read from that app's own computer, where its copy is
/// (`local`), and one this computer alone keeps isn't shown there, said under the field. One
/// another computer alone keeps isn't shown here either.
fn where_shown(form: &mut Value, item: &Item, local_caller: bool, holder: Option<&str>, computer: &str) {
    let Some(fields) = form["fields"].as_array_mut() else { return };
    for field in fields.iter_mut().filter(|field| field.get("shows").is_some()) {
        if let Some(holder) = holder {
            field.as_object_mut().map(|f| f.remove("shows"));
            field["line"] = json!(format!("Kept only on {holder}, so it can’t be shown here."));
        } else if !local_caller && item.only_on_computer.is_some() {
            field.as_object_mut().map(|f| f.remove("shows"));
            field["line"] = json!(format!("Kept only on {computer}, so it can’t be shown here."));
        } else if !local_caller {
            field["shows"]["local"] = json!(true);
        }
    }
}
fn form_fields(item: Option<&Item>, computer: &str, ssh: bool) -> Vec<Value> {
    let mut fields = Vec::new();
    if item.is_none() && !ssh {
        fields.push(json!({"id":"kind","title":"Kind","kind":"choice","value":"login","choices":KINDS.into_iter().map(|k|json!({"id":kind_id(k),"title":kind_title(k)})).collect::<Vec<_>>()}));
    }
    fields.push(json!({"id":"name","title":"Name","kind":"text","value":item.map(|i|i.name.as_str()).unwrap_or_default(),"placeholder":"What it’s for, like GitHub"}));
    let mut add_kind = |kind: Kind, mut specific: Vec<Value>| {
        if item.is_none_or(|i| i.kind == kind) && (!ssh || kind == Kind::Key) {
            if item.is_none() && !ssh {
                for field in &mut specific {
                    field["shown"] = json!({"field":"kind","is":[kind_id(kind)]});
                }
            }
            fields.extend(specific);
        }
    };
    let sites = item.map(|i| i.sites.join(", ")).unwrap_or_default();
    let mut password = json!({"id":"password","title":"Password","kind":"secret"});
    let mut value = json!({"id":"value","title":"Value","kind":"secret"});
    let mut note = json!({"id":"text","title":"Text","kind":"secret","multi":true});
    if let Some(item) = item {
        password["placeholder"] = json!("Unchanged");
        value["placeholder"] = json!("Unchanged");
        note["placeholder"] = json!("Unchanged. Type here to replace it.");
        for (field, at) in [
            ("password", &mut password),
            ("value", &mut value),
            ("text", &mut note),
        ] {
            if item.fields.iter().any(|f| f == field) {
                at["shows"] = show(item, field);
            }
        }
    }
    add_kind(
        Kind::Login,
        vec![
            json!({"id":"site","title":"Site","kind":"text","value":sites,"placeholder":"github.com","line":"It’s filled in only on this site and those under it."}),
            json!({"id":"username","title":"Username","kind":"text","value":item.and_then(|i|i.username.as_deref()).unwrap_or_default(),"placeholder":"Email or username"}),
            password,
            json!({"id":"signInOnly","title":"Only for Signing In","kind":"switch","value":item.is_none_or(|i|i.only_for_signing_in()),"line":"Agents sign in with it in the browser, and can’t hand it to a command."}),
        ],
    );
    if ssh {
        let mut key_fields = vec![];
        if item.is_none() {
            key_fields.push(json!({"id":"keySource","title":"Key","kind":"choice","value":"paste","choices":[{"id":"paste","title":"Paste One"},{"id":"generate","title":"Make a New Ed25519 Key"}]}));
        }
        let mut private = json!({"id":"private_key","title":"Private Key","kind":"secret","checkSecret":true,"multi":true,"mono":true,"placeholder":if item.is_some(){"Unchanged"}else{"Paste your private key"}});
        if item.is_none() {
            private["shown"] = json!({"field":"keySource","is":["paste"]});
        }
        key_fields.push(private);
        add_kind(Kind::Key, key_fields);
    } else {
    let mut key_fields = vec![
        json!({"id":"hosts","title":"Hosts","kind":"text","value":sites,"placeholder":"api.example.com (optional)"}),
        value,
    ];
    if let Some(item) = item.filter(|i| i.kind == Kind::Key) {
        let extras = item
            .fields
            .iter()
            .filter(|f| f.as_str() != "value")
            .collect::<Vec<_>>();
        for field in &extras {
            key_fields.push(json!({"id":format!("field-{field}"),"title":label(field),"kind":"secret","placeholder":"Unchanged","shows":show(item,field)}));
        }
        if !extras.is_empty() {
            let mut choices = vec![json!({"id":"none","title":"None"})];
            choices.extend(extras.iter().map(|f| json!({"id":f,"title":label(f)})));
            key_fields.push(json!({"id":"remove","title":"Remove a Field","kind":"choice","value":"none","choices":choices}));
        }
    }
    key_fields.push(json!({"id":"more","title":if item.is_some(){"Add Fields"}else{"Other Fields"},"kind":"pairs","secret":true,"value":[],"pairs":{"key":"field_name","value":"Value"},"line":"For a key with more than one part, like an issuer ID."}));
    add_kind(Kind::Key, key_fields);
    }
    let mut file = json!({"id":"file","title":"File","kind":"file","file":{"choose":"Choose File…","none":"No file chosen"},"line":"At most about 700 KB."});
    if let Some(name) = item.and_then(|i| i.file_name.as_deref()) {
        file["value"] = json!({"name":name});
    }
    add_kind(Kind::File, vec![file]);
    add_kind(
        Kind::Note,
        vec![
            note,
            json!({"id":"readable","title":"Bots May Read It","kind":"switch","value":item.is_some_and(|i|i.readable==Some(true)),"line":"For what isn’t a secret, like a contact for App Review."}),
        ],
    );
    fields.push(json!({"id":"onlyHere","title":format!("Only on {}",capitalized(computer)),"kind":"switch","value":item.is_some_and(|i|i.only_on_computer.is_some()),"line":"Keep the saved value on this computer instead of sharing it with your other computers."}));
    fields
}
fn kept_words(state: &State, computer: &str) -> String {
    // (Each system's own words for where it keeps secrets: the Keychain on a Mac, Windows' own
    // protection for the account, the keyring on Linux. What else runs as you is in vault-08.md.)
    let store = if cfg!(target_os = "macos") {
        format!("{computer}’s Keychain")
    } else if cfg!(windows) {
        format!("Windows’ protected storage for your account on {computer}")
    } else {
        format!("{computer}’s keyring")
    };
    let kept = match (state.key_kept.as_deref(), state.key_account.as_deref()) {
        (Some("keychain"), _) => format!("Your Vault is kept in {computer}’s Keychain."),
        (Some("file"), Some(account)) => format!("Your Vault’s key is kept in a file only {account} can read on {computer}."),
        (Some("file"), None) => format!("Your Vault’s key is kept in a file only your account can read on {computer}."),
        (Some(_), _) => format!("Your Vault’s key is kept in {store}."),
        (None, _) => "Your Vault’s key is kept in each computer’s own safe store (the Keychain on a Mac).".into(),
    };
    format!("{kept} Bots never see SSH private keys or passwords saved only for signing in, but they can read the keys, files and notes you let them use.")
}
fn confirms(ctx: &Context) -> bool {
    ctx.request
        .headers
        .get("x-kuvo-confirms-you")
        .is_some_and(|v| v == "1")
}
fn who_id(who: &Who) -> String {
    match who {
        Who::Bot { bot } => format!("bot-{bot}"),
        Who::Project { project } => format!("project-{project}"),
        Who::Bots { .. } => "bots".into(),
        Who::Everyone { .. } => "everyone".into(),
    }
}
fn rank(how: &str) -> u8 {
    match how {
        "own" => 2,
        "ask" => 1,
        _ => 0,
    }
}
fn how_of(grants: &[&Grant], who: &Who, here: Option<&str>) -> &'static str {
    grants
        .iter()
        .find(|g| g.who == *who && (!matches!(who, Who::Project{..}) || g.computer.as_deref().is_none_or(|computer| Some(computer) == here)))
        .map(|g| match g.how {
            How::Own => "own",
            How::Ask => "ask",
        })
        .unwrap_or("no")
}
// An Ask can be a restriction on an otherwise permitted use. Removing it
// may expose an Own rule for the same call, even when the other rule names
// a project instead of a bot (or when a shared holder is ambiguous).
fn needs_confirmation(grants: &[&Grant], now: &str, wanted: &str) -> bool {
    rank(wanted) > rank(now)
        || (now == "ask" && wanted == "no"
            && grants.iter().any(|grant| grant.how == How::Own))
}
fn project_details<'a>(known: &'a Facts, grant: &Grant) -> Option<&'a Value> {
    let Who::Project { project } = &grant.who else { return None };
    known.grant_details.iter().find(|raw| raw["item"] == grant.item
        && raw["who"]["project"] == project.as_str()
        && raw["computer"].as_str() == grant.computer.as_deref())
}
/// Whether an item is kept on this computer and no other, so only its own bots can use it.
fn kept_only_here(known: &Facts, item: &Item) -> bool {
    item.only_on_computer.as_deref().is_some_and(|key| key == "here" || Some(key) == known.computer_key.as_deref())
}
/// Access a bot has and can't use: it's as it is, or taken away, and never changed to another.
fn only_taken_away(field: &mut Value) {
    let now = field["value"].clone();
    field["choices"].as_array_mut().expect("choices").retain(|choice| choice["id"] == now || choice["id"] == "no");
}
fn who_form(known: &Facts, item: &Item, confirms: bool) -> Value {
    let grants = known
        .grants
        .iter()
        .filter(|g| g.item == item.id)
        .collect::<Vec<_>>();
    let projects = grants
        .iter()
        .filter_map(|g| {
            if let Who::Project { project } = &g.who {
                Some((project, *g))
            } else {
                None
            }
        })
        .collect::<Vec<_>>();
    let choose = |who: Who, title: String, line: Option<&str>, current: Option<&str>| {
        let now = current.unwrap_or_else(|| how_of(&grants, &who, known.computer_key.as_deref()));
        let choices = [
            ("own", "Without asking"),
            ("ask", "Ask each time"),
            ("no", "Remove"),
        ]
        .into_iter()
        .filter(|(id, _)| confirms || !needs_confirmation(&grants, now, id))
        .map(|(id, title)| {
            let mut choice = json!({"id":id,"title":title});
            if needs_confirmation(&grants, now, id) {
                choice["verified"] = json!(true);
            }
            choice
        })
        .collect::<Vec<_>>();
        let mut field =
            json!({"id":who_id(&who),"title":title,"kind":"choice","value":now,"choices":choices});
        if let Some(line) = line {
            field["line"] = json!(line);
        }
        if !confirms && now == "no" {
            field["can"] = json!({"why":CANT_CONFIRM});
        }
        field
    };
    // One field for each that may use it. The bots that may not are on the page once, for all the
    // items: `rest` is what this form offers each of them, with the same verification flags.
    let mut fields = Vec::new();
    let only_here = kept_only_here(known, item);
    for bot in &known.bots {
        let who = Who::Bot { bot: bot.id.clone() };
        if how_of(&grants, &who, None) == "no" { continue; }
        // What's kept only on this computer is out of reach for a bot of another: one that has it
        // says so, and gets it back by moving here.
        let out_of_reach = only_here && bot.computer.is_some();
        let place = known.row_place(bot).map(|place| if out_of_reach { format!("{place}, where this item isn’t") } else { place });
        let mut field = choose(who, bot.name.clone(), place.as_deref(), None);
        if out_of_reach { only_taken_away(&mut field); }
        if bot.look.is_some() {
            field["face"] = face(bot);
        }
        fields.push(field);
    }
    // Missing bot metadata must not turn an existing permission into “Only you”.
    for grant in &grants {
        if let Who::Bot { bot } = &grant.who
            && known.bot(bot).is_none()
        {
            let line = if known.bots_missing.is_some() { "Not listed by your computers yet, or deleted" } else { "Deleted, or on a computer you removed" };
            let mut field = choose(grant.who.clone(), "Unavailable bot".into(), Some(line), None);
            only_taken_away(&mut field);
            fields.push(field);
        }
    }
    for (project, grant) in &projects {
        let computer = project_details(known, grant).and_then(|raw| raw["who"]["computerName"].as_str());
        let line = computer.map(|name| format!("{project} · {name}")).unwrap_or_else(|| (*project).clone());
        let name = std::path::Path::new(project).file_name().and_then(|n| n.to_str()).unwrap_or(project);
        let mut field = choose(
            Who::Project { project: (*project).clone() },
            format!("Agents in {name}"),
            Some(&line),
            Some(if grant.how == How::Own {"own"}else{"ask"}),
        );
        if grant.computer.is_some() && grant.computer != known.computer_key {
            field["id"] = json!(format!("remote-project-{}-{project}", grant.computer.as_deref().unwrap_or_default()));
            field["can"] = json!({"why":computer.map(|name|format!("Change this permission on {name}.")).unwrap_or_else(||"Change this permission on its computer.".into())});
        }
        fields.push(field);
    }
    fields.push(choose(Who::Bots { bots: true }, "My bots".into(), Some("Includes future bots"), None));
    fields.push(choose(Who::Everyone { everyone: true }, "Every agent".into(), Some("Includes all bots and projects"), None));
    fields.push(json!({"id":"paused","title":"Pause access for all agents","kind":"switch","value":known.state.paused_items.contains_key(&item.id),"line":"Offline computers pause when they reconnect."}));
    let line = if item.only_for_signing_in() {
        format!("Kuvo signs in on {} without showing agents the password.", item.sites.join(", "))
    } else if item.kind == Kind::Login {
        format!("Agents can sign in on {} and read the password in commands.", item.sites.join(", "))
    } else if item.ssh_public_key.is_some() {
        "Kuvo signs for agents without showing them the private key.".into()
    } else if item.kind == Kind::Key {
        "Agents with access can read this key.".into()
    } else {
        "Agents with access can read this item.".into()
    };
    let line = known.bots_missing.iter().fold(line, |line, missing| format!("{line} {missing}"));
    let mut form = json!({"title":format!("Who can use {}?",item.name),"accessTitle":format!("Add access to {}",item.name),"submit":"Save","fields":fields,"line":line});
    if !known.bots.is_empty() {
        let each = choose(Who::Bot { bot: String::new() }, String::new(), None, Some("no"));
        form["rest"] = json!({"value":each["value"],"choices":each["choices"]});
        if !each["can"].is_null() { form["rest"]["can"] = each["can"].clone(); }
        if only_here { form["rest"]["here"] = json!(true); }
    }
    form
}

/// The consequence of removing a staged permission belongs to its menu.
/// Individual permissions are independent. A project can still require approval
/// even for a bot with its own grant.
fn access_check(values: &Value) -> Value {
    let mut fields = Vec::new();
    let group = |id: &str, name: &str| match text(&values[id]) {
        "own" => Some(format!("{name} · Without asking")),
        "ask" => Some(format!("{name} · Ask each time")),
        _ => None,
    };
    let everyone = group("everyone", "Every agent");
    let bots = group("bots", "My bots").or_else(|| everyone.clone());
    let active = values.as_object().into_iter().flatten()
        .filter(|(_, value)| matches!(text(value), "ask" | "own"))
        .map(|(id, _)| id.as_str()).collect::<Vec<_>>();
    let projects = active.iter().any(|id| id.starts_with("project-") || id.starts_with("remote-project-"));
    for id in &active {
        let other = (active.len() > 1).then_some("Other permissions still apply.");
        let words = match *id {
            "bots" => everyone.as_deref().or(other),
            id if id.starts_with("bot-") => bots.as_deref().or(projects.then_some("Project permissions still apply.")),
            _ => other,
        };
        if let Some(words) = words {
            fields.push(json!({"id":id,"words":words,"tone":"quiet"}));
        }
    }
    json!({"fields":fields,"ready":true})
}
fn may_always(ask: &Value) -> bool {
    ask.get("group").is_none_or(Value::is_null) && ask["always"] != false
}
fn ask_row(ask: &Value, known: &Facts, confirms: bool, computer: &str) -> Value {
    let asker = ask["botName"]
        .as_str()
        .or_else(|| ask["sessionName"].as_str())
        .unwrap_or("An agent");
    let bot = ask["bot"].as_str().and_then(|id| known.bots.iter().find(|bot| bot.id == id));
    let use_item = ask["kind"] == "use";
    // What it asked for by name, where it named it (`vault_ask`'s `name`).
    let wanted = ask["wantName"].as_str().filter(|name| !name.trim().is_empty());
    let title = if use_item {
        format!(
            "{asker} wants to use “{}”",
            ask["itemName"].as_str().unwrap_or("an item")
        )
    } else if let Some(name) = wanted {
        format!("{asker} asked for {name}")
    } else {
        format!(
            "{asker} needs {}",
            ask["need"].as_str().unwrap_or("something from your Vault")
        )
    };
    let mut row = json!({"id":format!("ask-{}",text(&ask["id"])),"title":title,"kind":"actions"});
    if let Some(bot) = bot {
        row["face"] = face(bot);
    }
    let words = ask["why"]
        .as_str()
        .map(str::to_owned)
        .into_iter()
        .chain(ask["site"].as_str().map(|s| format!("On {s}")))
        .collect::<Vec<_>>()
        .join(" · ");
    if !words.is_empty() {
        row["line"] = json!(words);
    }
    let mut actions = vec![json!({"id":"no","title":"Don’t Allow"})];
    let asked = ask["wantKind"].as_str().and_then(Adds::of_asked);
    if use_item {
        actions.push(json!({"id":"once","title":"Allow Once"}));
        if may_always(ask) {
            let mut action = json!({"id":"always","title":"Always Allow…","verified":true,"confirm":{"title":format!("Let {asker} use “{}” on its own?",ask["itemName"].as_str().unwrap_or("it")),"body":"From now on it uses it without asking you. Change that in its Who Can Use It.","button":"Always Allow"}});
            if !confirms {
                action["can"] = json!({"why":CANT_CONFIRM});
            }
            actions.push(action);
        }
    } else if asked.is_some() || known.items.is_empty() {
        // The sheet that adds what it asked for, its name filled in and only it chosen to use it.
        let adds = asked.unwrap_or(Adds::ApiKey);
        let mut form = add_form(known, adds, computer, wanted, bot.map(|bot| bot.id.as_str()));
        // (A conversation's ask, or a bot not among those listed: nobody else is chosen for it, so
        // it's given to the one that asked and to no one more.)
        if bot.is_none()
            && let Some(who) = form["fields"].as_array_mut().and_then(|fields| fields.iter_mut().find(|f| f["id"] == "who")) {
            who["value"] = json!("nobody");
        }
        let mut from = json!({"title":asker,"line":match adds { Adds::ApiKey => "asked for this key", Adds::SignIn => "asked for this sign-in", Adds::SshKey => "asked for this SSH key", Adds::File => "asked for this file", Adds::Note => "asked for this note" }});
        if let Some(bot) = bot { from["face"] = face(bot); }
        form["from"] = from;
        actions.push(json!({"id":"give","title":"Give…","form":form}));
    } else {
        let mut fields = vec![
            json!({"id":"item","title":"Item","kind":"choice","value":"","choices":known.items.iter().map(|i|json!({"id":i.id,"title":i.name,"line":line(i)})).collect::<Vec<_>>()}),
        ];
        if may_always(ask) {
            let mut field = json!({"id":"how","title":"For","kind":"choice","value":"once","choices":[{"id":"once","title":"This Once"},{"id":"always","title":"From Now On","verified":true}]});
            if !confirms {
                field["can"] = json!({"why":CANT_CONFIRM});
            }
            fields.push(field);
        }
        let mut form =
            json!({"title":format!("Give {asker} an Item"),"submit":"Give","fields":fields});
        if let Some(need) = ask["need"].as_str() {
            form["note"] = json!(format!("It needs {need}."));
        }
        actions.push(json!({"id":"give","title":"Give…","form":form}));
    }
    if !known.bots_ready && ask["bot"].is_string() {
        actions.retain(|action| action["id"] != "give");
    }
    row["actions"] = json!(actions);
    row
}
/// An integration's token in the activity, by the integration's name (`titles`, by its id) rather
/// than the name its vault item is kept under. None for anything else.
fn token_name(item_name: &str, titles: &BTreeMap<String, String>) -> Option<String> {
    let (app, _) = item_name.strip_prefix("Marketplace · ").filter(|_| crate::marketplace::connections::is_cred_name(item_name))?.rsplit_once(" · ")?;
    Some(format!("{} token", titles.get(app).map_or(app, String::as_str)))
}
fn activity_sentence(entry: &Value) -> String {
    let what = text(&entry["what"]);
    let how = text(&entry["how"]);
    let agent = entry["botName"]
        .as_str()
        .or_else(|| entry["sessionName"].as_str());
    let named = entry["itemName"].as_str().map(|n| format!("“{n}”"));
    let thing = named.as_deref().unwrap_or("an item");
    let actor = agent.unwrap_or("an agent");
    let title = match what {
        "added" => "Added",
        "changed" => "Changed",
        "removed" => "Removed",
        "shown" => "Looked at",
        _ => "",
    };
    if entry["mine"] == true {
        match what {
            "allowed" => {
                return format!(
                    "Let {actor} use {thing}{}",
                    if how == "always" {
                        " from now on"
                    } else {
                        " once"
                    }
                );
            }
            "declined" => return format!("Said no to {actor} using {thing}"),
            _ if !title.is_empty() => return format!("{title} {thing}"),
            _ => {}
        }
    }
    if entry.get("client").is_none() {
        match what {
            "allowed" => {
                return format!(
                    "{} {}",
                    agent.unwrap_or("An agent"),
                    if how == "always" {
                        format!("may use {thing} from now on")
                    } else {
                        format!("was allowed {thing} once")
                    }
                );
            }
            "declined" => return format!("{} wasn’t allowed {thing}", agent.unwrap_or("An agent")),
            "added" | "changed" | "removed" | "shown" => {
                return format!(
                    "{} was {}",
                    named.as_deref().unwrap_or("An item"),
                    match what {
                        "added" => "added",
                        "changed" => "changed",
                        "removed" => "removed",
                        _ => "looked at",
                    }
                );
            }
            _ => {}
        }
    }
    let you = entry["client"]
        .as_str()
        .map(|c| format!("You, on {},", if c == "Mac" { "your Mac" } else { c }))
        .unwrap_or("You".into());
    let who = agent.unwrap_or(if entry.get("client").is_none() {
        "An agent"
    } else {
        &you
    });
    let where_ = entry["site"]
        .as_str()
        .map(|s| format!(" on {s}"))
        .or_else(|| entry["program"].as_str().map(|p| format!(" with {p}")))
        .unwrap_or_default();
    match what {
        "used" => format!(
            "{who} used {thing}{where_}{}",
            match how {
                "once" => ", allowed once",
                "always" => ", now always allowed",
                _ => "",
            }
        ),
        "asked" => {
            if named.is_none() {
                format!("{who} asked for something from the Vault")
            } else {
                format!("{who} asked to use {thing}{where_}")
            }
        }
        "allowed" => format!(
            "{you} let {actor} use {thing}{}",
            if how == "always" {
                " from now on"
            } else {
                " once"
            }
        ),
        "declined" => format!("{you} said no to {actor} using {thing}"),
        "refused" => match how {
            "wrong site" => format!(
                "Refused {thing}{where_}: not one of its sites. {} was paused",
                entry["botName"].as_str().unwrap_or("The bot")
            ),
            "paused" => format!("{who} couldn’t use {thing}: paused"),
            "autopilot" => {
                if named.is_none() {
                    format!("{who} went on without something from your Vault, on Autopilot")
                } else {
                    format!("{who} left {thing} for you, on Autopilot")
                }
            }
            _ => format!("{who} wasn’t allowed {thing}"),
        },
        "added" | "changed" | "removed" | "shown" => {
            format!("{you} {} {thing}", title.to_lowercase())
        }
        "granted" => format!(
            "{} is now {} by {}",
            capitalized(thing),
            if how == "own" {
                "used on its own"
            } else {
                "asked for each time"
            },
            entry["botName"].as_str().unwrap_or("everyone allowed")
        ),
        "ungranted" => format!(
            "{} taken away from {}",
            capitalized(thing),
            entry["botName"].as_str().unwrap_or("an agent")
        ),
        "paused" => entry["botName"]
            .as_str()
            .map(|b| format!("{b}’s use of the Vault was paused"))
            .unwrap_or("The Vault was paused".into()),
        "resumed" => entry["botName"]
            .as_str()
            .map(|b| format!("{b}’s use of the Vault goes on again"))
            .unwrap_or("The Vault goes on again".into()),
        _ => format!("{who}: {what} {thing}"),
    }
}
/// What an item is, as its row's icon (a name from the set every client has) and the filter it's
/// found under.
fn kind_of(item: &Item) -> (&'static str, &'static str) {
    match item.kind {
        _ if item.ssh_public_key.is_some() => ("terminal-window", "ssh-keys"),
        Kind::Login => ("globe", "sign-ins"),
        Kind::Key => ("key", "api-keys"),
        Kind::File => ("file", "files"),
        Kind::Note => ("note", "notes"),
    }
}
/// The filters the item list offers, in order, with their words.
const FILTERS: [(&str, &str); 5] = [("sign-ins", "Sign-ins"), ("api-keys", "API Keys"), ("ssh-keys", "SSH Keys"), ("files", "Files"), ("notes", "Notes")];
/// From how many items the list can be searched (and says how many there are).
const SEARCHED_FROM: usize = 10;
/// From how many items, of two kinds or more, the list offers its filters.
const FILTERED_FROM: usize = 8;

/// A size in bytes as people read it: 1.2 KB, 640 bytes.
fn size_words(bytes: u64) -> String {
    kuvo_protocol::display_words::file_size(bytes)
}
/// An item's one quiet line: where it signs in and as whom, what kind of key, a file's name and
/// size.
// A rename or unlink also invalidates an open edit's list of affected services.
fn edit_stamp(item: &Item, details: &Value) -> u64 {
    if details["integrationOnly"] != true { return item.changed; }
    use sha2::{Digest,Sha256};
    let digest = Sha256::digest(json!([item.changed,details["integrations"]]).to_string());
    u64::from_be_bytes(digest[..8].try_into().unwrap())
}

fn show_key_uses(row: &mut Value, item: &Item, details: &Value) {
    let Some(integrations) = details["integrations"].as_array() else {
        row["line"] = json!("Couldn’t check which integrations use this key. Waiting for the main computer.");
        row["actions"] = json!([]);
        return;
    };
    let uses = integrations.iter()
        .map(|app| format!("{} ({})", text(&app["title"]), text(&app["url"])))
        .collect::<Vec<_>>().join(", ");
    row["line"] = if uses.is_empty() { json!("For integrations only") } else { json!(format!("Used by {uses}")) };
    let actions = row["actions"].as_array_mut().expect("Vault item actions");
    actions.retain(|action| action["id"] != "who");
    for action in actions {
        match action["id"].as_str() {
            Some("edit") => {
                action["itemChanged"] = json!(edit_stamp(item,details));
                if !uses.is_empty() {
                    action["form"]["note"] = json!(format!("Changing this key updates {uses}. Leave it blank to keep the current key."));
                }
            }
            Some("delete") if !uses.is_empty() => {
                action["confirm"]["body"] = json!(format!("{uses} will stop working until you add another key."));
            }
            _ => {}
        }
    }
}

fn quiet_line(item: &Item, details: &Value) -> String {
    let parts: Vec<String> = match item.kind {
        _ if item.ssh_public_key.is_some() => {
            let words: Vec<String> = ["sshKeyType", "sshFingerprint"].iter().filter_map(|field| details[*field].as_str().map(str::to_owned)).collect();
            if words.is_empty() { vec!["SSH key".into()] } else { words }
        }
        Kind::Login => item.sites.first().cloned().into_iter().chain(item.username.clone()).collect(),
        Kind::Key => std::iter::once("API key".to_owned()).chain((!item.sites.is_empty()).then(|| item.sites.join(", "))).collect(),
        Kind::File => item.file_name.clone().into_iter().chain(item.file_size.map(size_words)).collect(),
        Kind::Note => vec![if item.readable == Some(true) { "Note bots may read".into() } else { "Secret note".into() }],
    };
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" · ")
}
/// Who may use an item, in a word or two, where it isn't the default (My Bots, on their own):
/// "Asks first", "2 bots", "Only you".
fn who_tags(known: &Facts, item: &Item) -> Vec<String> {
    let grants = known.grants.iter().filter(|grant| grant.item == item.id).collect::<Vec<_>>();
    if matches!(grants.as_slice(), [grant] if grant.who == (Who::Bots { bots: true }) && grant.how == How::Own) {
        return Vec::new();
    }
    let mut tags = Vec::new();
    let broad = grants.iter().any(|grant| matches!(grant.who, Who::Bots { .. } | Who::Everyone { .. }));
    if grants.iter().any(|grant| matches!(grant.who, Who::Everyone { .. })) {
        tags.push("Every agent".to_owned());
    } else if !broad {
        let bots = grants.iter().filter_map(|grant| match &grant.who { Who::Bot { bot } => Some(bot), _ => None }).collect::<Vec<_>>();
        let projects = grants.iter().filter(|grant| matches!(grant.who, Who::Project { .. })).count();
        match (bots.as_slice(), projects) {
            ([], 0) => tags.push("Only you".into()),
            ([bot], 0) => tags.push(known.bot(bot).map_or_else(|| "1 bot".to_owned(), |bot| known.called(bot))),
            ([a, b], 0) if !grants.iter().any(|g| g.how == How::Ask) => {
                // Grants establish the count even before names arrive.
                let name = |id: &String| known.bot(id).map(|bot| known.called(bot));
                tags.push(match (name(a), name(b)) {
                    (Some(first), Some(second)) => format!("{first}, {second}"),
                    _ => "2 bots".to_owned(),
                });
            }
            (bots, 0) => tags.push(format!("{} bots", bots.len())),
            ([], 1) => tags.push("1 project".into()),
            ([], projects) => tags.push(format!("{projects} projects")),
            (bots, projects) => tags.push(format!("{} bots, {projects} {}", bots.len(), if projects == 1 { "project" } else { "projects" })),
        }
    }
    if grants.iter().any(|grant| grant.how == How::Ask) {
        tags.insert(0, "Asks first".into());
    }
    tags
}
/// The kinds of item a sheet adds.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Adds {
    SignIn,
    ApiKey,
    SshKey,
    File,
    Note,
}
impl Adds {
    const ALL: [Adds; 5] = [Adds::SignIn, Adds::ApiKey, Adds::SshKey, Adds::File, Adds::Note];
    fn action(self) -> &'static str {
        match self {
            Adds::SignIn => "add-login",
            Adds::ApiKey => "add-key",
            Adds::SshKey => "add-ssh",
            Adds::File => "add-file",
            Adds::Note => "add-note",
        }
    }
    fn of_action(action: &str) -> Option<Adds> {
        Adds::ALL.into_iter().find(|adds| adds.action() == action)
    }
    /// What a bot asked for (`vault_ask`'s `kind`).
    fn of_asked(kind: &str) -> Option<Adds> {
        match kind {
            "sign-in" => Some(Adds::SignIn),
            "api-key" => Some(Adds::ApiKey),
            "ssh-key" => Some(Adds::SshKey),
            "file" => Some(Adds::File),
            "note" => Some(Adds::Note),
            _ => None,
        }
    }
    fn menu_words(self) -> (&'static str, &'static str) {
        match self {
            Adds::SignIn => ("Sign-in", "globe"),
            Adds::ApiKey => ("API Key", "key"),
            Adds::SshKey => ("SSH Key", "terminal-window"),
            Adds::File => ("File", "file"),
            Adds::Note => ("Note", "note"),
        }
    }
    /// The values its form's fields stand for, as an item of this kind.
    fn kind(self, values: &mut Value) {
        values["kind"] = json!(match self { Adds::SignIn => "login", Adds::ApiKey | Adds::SshKey => "key", Adds::File => "file", Adds::Note => "note" });
        if self == Adds::SshKey && values["keySource"].is_null() {
            values["keySource"] = json!("paste");
        }
    }
}
/// Who can use what's added: My Bots, only some of them (by their faces), or nobody for now; one
/// bot already chosen where one asked for it.
fn who_field(known: &Facts, adds: Adds, asker: Option<&str>) -> Value {
    let line = match adds {
        Adds::SshKey => "Bots that can use it sign with it, and never see the private key.",
        Adds::SignIn => "Bots that can use it sign in with it in Kuvo’s browser.",
        _ => "Bots that can use it can also read it.",
    };
    let mut choices = vec![json!({"id":"bots","title":"My Bots"})];
    if known.bots_ready && !known.bots.is_empty() {
        choices.push(json!({"id":"some","title":"Only Some"}));
    }
    choices.push(json!({"id":"nobody","title":"Nobody for Now"}));
    let asker = asker.filter(|bot| known.bots.iter().any(|b| b.id == *bot));
    let mut field = json!({"id":"who","title":"Who can use it","kind":"choice","value":if asker.is_some() {"some"} else {"bots"},"choices":choices,"line":line});
    if known.bots_ready && !known.bots.is_empty() {
        // (Any of the page's `bots`: the one who asked first, then the rest A–Z.)
        // (An app from before `all` shows only `choices`: the one who asked.)
        let asked = asker.and_then(|id| known.bot(id)).map(|bot| json!({"id":bot.id,"title":bot.name,"face":face(bot)}));
        field["many"] = json!({"id":"bots","on":"some","value":asker.into_iter().collect::<Vec<_>>(),"choices":asked.into_iter().collect::<Vec<_>>(),"all":true});
        if let Some(missing) = &known.bots_missing { field["many"]["line"] = json!(missing); }
    } else if let Some(missing) = &known.bots_missing {
        // (None to pick from yet: it's said all the same that there may be some.)
        field["line"] = json!(format!("{line} {missing}"));
    }
    field
}
/// Who was chosen in an add sheet, as the add's `who` (none: My Bots, the default the main
/// computer gives), or what to say under the field.
fn chosen_who(known: &Facts, values: &Value) -> Result<Option<Value>, String> {
    match values["who"].as_str() {
        None | Some("bots") => Ok(None),
        Some("nobody") => Ok(Some(json!([]))),
        Some("some") => {
            let picked = values["bots"].as_array().map(Vec::as_slice).unwrap_or_default();
            if picked.is_empty() {
                return Err("Pick the bots that can use it, or choose Nobody for Now.".into());
            }
            let Some(bots) = picked.iter().map(|id| known.bot(id.as_str()?)).collect::<Option<Vec<_>>>() else {
                return Err(known.bots_missing.as_deref().map_or_else(|| "A bot you picked isn’t there any more. Pick again, or choose Nobody for Now.".into(), unsure));
            };
            if values["onlyHere"] == true && let Some(words) = cant_reach(&bots) {
                return Err(words);
            }
            Ok(Some(bots.into_iter().map(|bot| json!({"bot":bot.id})).collect()))
        }
        Some(_) => Err("Choose who can use it.".into()),
    }
}
/// What's said of a bot that isn't listed while some may be missing: never that it's gone.
fn unsure(missing: &str) -> String {
    format!("{missing} Kuvo can’t check a bot you picked yet. Try again in a moment.")
}
/// Why a bot that isn't listed can't be given anything: it's gone, so the page is read again, or
/// that can't be told now.
async fn not_listed(ctx: &Context, known: &Facts) -> Refusal {
    match &known.bots_missing {
        Some(missing) => refused(StatusCode::SERVICE_UNAVAILABLE, unsure(missing)),
        None => stale(read(ctx).await),
    }
}
/// That what's kept only on this computer is out of reach for those of `bots` that live on another.
fn cant_reach(bots: &[&Bot]) -> Option<String> {
    let mut away = bots.iter().filter_map(|bot| Some((bot, bot.computer.as_deref()?)));
    let (bot, computer) = away.next()?;
    Some(match away.count() {
        0 => format!("{} lives on {computer}, so it can’t use what’s kept only here.", bot.name),
        more => format!("{} and {more} more live on other computers, so they can’t use what’s kept only here.", bot.name),
    })
}
/// Whether Give… answers the ask once with what it added: a conversation's always (nobody's
/// chosen for one), a bot's where it's among those chosen (`who` none: My Bots).
fn gives_to_asker(ask: &Value, who: &Value) -> bool {
    match (ask["bot"].as_str(), who) {
        (None, _) | (Some(_), Value::Null) => true,
        (Some(bot), Value::Array(chosen)) => chosen.iter().any(|each| each["bot"] == bot),
        _ => false,
    }
}
/// The sheet that adds one kind of item, its name filled in where a bot asked for it by name.
fn add_form(known: &Facts, adds: Adds, computer: &str, name: Option<&str>, asker: Option<&str>) -> Value {
    let only_here = json!({"id":"onlyHere","title":format!("Only on {}",capitalized(computer)),"kind":"switch","value":crate::vault::ADD_ONLY_HERE,"line":"Keep the saved value on this computer instead of sharing it with your other computers."});
    let named = |placeholder: &str| json!({"id":"name","title":"Name","kind":"text","value":name.unwrap_or_default(),"placeholder":placeholder});
    let (title, line, mut fields) = match adds {
        Adds::SignIn => {
            let fields = form_fields(None, computer, false).into_iter().filter(|f| f["shown"].is_null() || f["shown"]["is"] == json!(["login"])).filter(|f| f["id"] != "kind" && f["id"] != "onlyHere").map(|mut f| { f.as_object_mut().unwrap().remove("shown"); f }).collect::<Vec<_>>();
            ("Add Website Sign-in", None, fields)
        }
        Adds::SshKey => ("Add SSH Key", None, form_fields(None, computer, true).into_iter().filter(|f| f["id"] != "onlyHere").collect()),
        Adds::ApiKey => ("Add API Key", None, vec![named("OpenAI, or OPENAI_API_KEY"), json!({"id":"value","title":"Key","kind":"secret","placeholder":"Paste the key","mono":true})]),
        Adds::File => ("Add File", None, vec![
            json!({"id":"file","title":"File","kind":"file","file":{"choose":"Choose File…","none":"No file chosen","replace":"Replace…","drop":"Drop a file here, or choose one."},"line":"One file, at most about 700 KB."}),
            named("What it’s for, like Staging .env"),
        ]),
        Adds::Note => ("Add Note", Some("For secret text such as recovery codes or license keys."), vec![named("What it’s for, like GitHub Recovery Codes"), json!({"id":"text","title":"Text","kind":"secret","multi":true,"mono":true})]),
    };
    if let Some(name) = name.filter(|_| matches!(adds, Adds::SignIn | Adds::SshKey))
        && let Some(field) = fields.iter_mut().find(|f| f["id"] == "name") {
        field["value"] = json!(name);
    }
    fields.push(who_field(known, adds, asker));
    fields.push(only_here);
    let mut form = json!({"title":title,"submit":"Save","fields":fields});
    if let Some(line) = line { form["line"] = json!(line); }
    form
}
/// The Add… menu: each kind's sheet, then importing (only from the app on this computer, where the
/// export file is).
fn add_menu(known: &Facts, computer: &str, local_caller: bool) -> Value {
    let mut menu = Adds::ALL.into_iter().map(|adds| {
        let (title, icon) = adds.menu_words();
        json!({"id":adds.action(),"title":title,"icon":icon,"form":add_form(known, adds, computer, None, None)})
    }).collect::<Vec<_>>();
    if local_caller {
        menu.push(json!({"id":"import","title":"Import from a Password Manager…","icon":"download","sheet":"vault-import","divider":true}));
    }
    // COMPAT(2027-03-11): (An app from before the menu adds a sign-in, as it did.)
    // Goes when all supported peers, clients and rollback releases use the replacement.
    json!({"id":"add","title":"Add…","menu":menu,"form":add_form(known, Adds::SignIn, computer, None, None)})
}
/// When something happened, as the page says it: "today", "yesterday", "Nov 28", "Nov 28, 2025".
fn day_words(at: jiff::Zoned, now: &jiff::Zoned) -> String {
    let (day, today) = (at.date(), now.date());
    if day == today {
        "today".into()
    } else if today.yesterday().is_ok_and(|yesterday| yesterday == day) {
        "yesterday".into()
    } else if day.year() == today.year() {
        at.strftime("%b %-d").to_string()
    } else {
        at.strftime("%b %-d, %Y").to_string()
    }
}
pub async fn read(ctx: &Context) -> Value {
    let known = facts(ctx, !ctx.quiet && !ctx.searching).await;
    let computer = if ctx.whole_tab || ctx.vault_action.is_some() {
        if super::pages::from_here(ctx) {
            super::pages::in_words(&super::pages::local_title())
        } else { "this computer".into() }
    } else { computer(ctx).await };
    let known = match known {
        Ok(k) => Facts { here: capitalized(&computer), ..k },
        Err(e) => {
            let reply = e.reply();
            let status = reply.status;
            let body = reply
                .body
                .collect()
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b.to_bytes()).ok())
                .unwrap_or_default();
            return unread(
                "vault",
                "Vault",
                if status == StatusCode::FORBIDDEN {
                    format!("Only Kuvo on your devices can open {computer}’s Vault.")
                } else {
                    body["message"]
                        .as_str()
                        .unwrap_or("This computer's settings couldn't be read.")
                        .to_owned()
                },
            );
        }
    };
    let mut notes = Vec::new();
    let mut groups = Vec::new();
    let state = &known.state;
    if state.locked {
        let named = if computer.starts_with("this ") {
            capitalized(&computer)
        } else {
            computer.clone()
        };
        return unread(
            "vault",
            "Vault",
            match &state.locked_why {
                Some(why) => format!("{named}’s Vault is locked. {why}"),
                None => format!(
                    "{named}’s Vault is locked. Its older key is needed once, or the computer’s safe store isn’t available. The saved items haven’t been removed."
                ),
            },
        );
    }
    if state.tampered && let Some(rebuild) = ctx.settings.vault.rebuilding().await {
        // (In place of the rest: what's in it isn't known, so it's never drawn as empty.)
        let rebuild = if crate::vault::on_this_computer(&ctx.request) { rebuild } else { damaged::Rebuild::There };
        // (Named here also where the page is one of a tab's: it may be read from another computer.)
        let named = self::computer(ctx).await;
        // (With its revision, which holds what the question says: nobody agrees to other counts than they read.)
        return stamped(page("vault", "Vault", vec![damaged::vault(&named, &rebuild)]));
    }
    if state.tampered {
        notes.push(json!({"words":"Its files were damaged or changed outside Kuvo, so it uses none of them, nothing can be added, and every agent’s use is paused. The files and the passwords are left as they are.","tone":"warning"}));
    }
    if !state.agents {
        notes.push(json!({"words":format!("Bots can’t use {computer}’s Vault yet."),"tone":"quiet"}));
    }
    let confirms = confirms(ctx);
    let local_caller = crate::vault::on_this_computer(&ctx.request);
    let zone = ctx
        .settings
        .setup
        .time_zone()
        .and_then(|(name, _)| jiff::tz::TimeZone::get(&name).ok())
        .unwrap_or_else(jiff::tz::TimeZone::system);
    // Calendar labels use the current date in the selected time zone.
    let now = jiff::Timestamp::now().to_zoned(zone.clone());
    // Waiting for You, only when something is: what bots asked for, and the bots paused.
    let mut waiting = known.asks.iter().map(|ask| ask_row(ask, &known, confirms, &computer)).collect::<Vec<_>>();
    if state.made {
        for (who, why) in &state.paused_bots {
            let bot = known.bots.iter().find(|b| b.id == *who);
            let name = bot.map(|b| b.name.as_str()).unwrap_or(if who.starts_with("bot_") { "A bot" } else { "A conversation" });
            let mut row = json!({"id":format!("paused-{who}"),"title":format!("{name} is paused"),"line":why,"kind":"actions","actions":[{"id":"go-on","title":"Let Go On"}]});
            if let Some(bot) = bot { row["face"] = face(bot); }
            waiting.push(row);
        }
    }
    if !waiting.is_empty() {
        let mut card = group("asks", waiting);
        card["title"] = json!("Waiting for You");
        groups.push(card);
    }
    // Items: one list, A–Z, each row its kind's icon, its name, one quiet line, and only what
    // isn't the default.
    let item_row = |item: &Item| {
        let ssh = item.ssh_public_key.is_some();
        let details = &known.item_details[&item.id];
        let item_line = quiet_line(item, details);
        let (icon, filter) = kind_of(item);
        let mut tags = who_tags(&known, item);
        let mut row=json!({"id":format!("item-{}",item.id),"title":item.name,"line":item_line,"kind":"actions","icon":icon,"filter":filter,"actions":[
            {"id":"edit","title":"Edit…","itemChanged":item.changed,"form":{"title":item.name,"submit":"Save","fields":form_fields(Some(item),&computer,ssh),"note":"A value left empty stays as it is."}},
            {"id":"who","title":"Who Can Use It…","form":who_form(&known,item,confirms)},
            {"id":"delete","title":"Delete…","style":"destructive","confirm":{"title":format!("Delete “{}” from the Vault?",item.name),"body":"Agents can’t use it any more. The account or service it’s for isn’t affected.","button":"Delete"}}
        ]});
        if let Some(public) = &item.ssh_public_key {
            row["actions"].as_array_mut().unwrap().push(json!({"id":"copy-public-key","title":"Copy Public Key","copies":public}));
            row["actions"][0]["form"]["fields"].as_array_mut().unwrap().push(json!({"id":"publicKey","title":"Public Key","kind":"text","value":public,"can":{"why":"Safe to share. This is the public key."},"mono":true}));
        }
        if item.only_on_computer.as_deref().is_some_and(|key| key != "here") && known.computer_key.is_none() {
            row["actions"] = json!([]);
            row["aside"] = json!("Checking where it’s kept…");
            return row;
        }
        let held_elsewhere = item.only_on_computer.is_some() && (details["availableHere"] == false || item.only_on_computer.as_deref().is_some_and(|key| key != "here" && Some(key) != known.computer_key.as_deref()));
        let holder = held_elsewhere.then(|| details["onlyOnComputerName"].as_str().unwrap_or("another computer"));
        where_shown(&mut row["actions"][0]["form"], item, local_caller, holder, &computer);
        if item.only_on_computer.is_some() {
            let held = details["onlyOnComputerName"].as_str();
            let elsewhere = details["availableHere"] == false || item.only_on_computer.as_deref().is_some_and(|key| key != "here" && Some(key) != known.computer_key.as_deref());
            let holding = held.unwrap_or("another computer");
            let away = details["onlyOnComputerAway"] == true;
            let note = if elsewhere {
                if away { format!("{holding} is away. It holds this item.") }
                else { format!("{holding} holds this item.") }
            } else { format!("Only on {}",capitalized(&computer)) };
            if elsewhere && !away { row["line"] = json!(format!("{item_line} · {note}")); }
            tags.push(if elsewhere {format!("Only on {holding}")}else{format!("Only on {}",capitalized(&computer))});
            if elsewhere {
                // Edited and deleted from here, by the computer that holds it (#5646): new values go
                // to it sealed, and nothing of its value comes here, so nothing here shows or
                // compares one, and where it's kept stays as it is. Who can use it is still set
                // where it's held.
                for action in row["actions"].as_array_mut().unwrap() {
                    match action["id"].as_str() {
                        Some("edit") => {
                            if let Some(fields) = action["form"]["fields"].as_array_mut() {
                                fields.retain(|field| field["id"] != "onlyHere");
                                for field in fields.iter_mut().filter_map(Value::as_object_mut) {
                                    field.remove("shows");
                                    field.remove("checkSecret");
                                }
                            }
                            action["form"]["note"] = json!(format!("{holding} saves the change. A value left empty stays as it is."));
                            if away { action["can"] = json!({"why":format!("{holding} is away. It can be changed once it’s back.")}); }
                        }
                        Some("delete") => {
                            if away { action["can"] = json!({"why":format!("{holding} is away. It can be deleted once it’s back.")}); }
                        }
                        _ if action["copies"].is_null() => action["can"] = json!({"why":note}),
                        _ => {}
                    }
                }
            }
        }
        if !known.bots_ready || known.computer_key.is_none() {
            row["actions"].as_array_mut().unwrap().retain(|a| a["id"] != "who");
        } else if ctx.whole_tab {
            // Never call absence from a bounded history “never used”.
            for field in row["actions"][1]["form"]["fields"].as_array_mut().into_iter().flatten() {
                let Some(bot) = text(&field["id"]).strip_prefix("bot-") else {continue};
                if let Some(used) = known.activity.iter().find(|e| e["item"]==item.id && e["bot"]==bot && e["what"]=="used")
                    && let Some(at) = used["at"].as_i64().and_then(|ms|jiff::Timestamp::from_millisecond(ms).ok()) {
                    let at=at.to_zoned(zone.clone());
                    let used=format!("Used {} at {}",day_words(at.clone(),&now),at.strftime("%-I:%M %p"));
                    field["line"]=json!(match field["line"].as_str() { Some(line) => format!("{line} · {used}"), None => used });
                }
            }
        }
        if details["integrationOnly"] == true {
            tags.clear();
            show_key_uses(&mut row, item, details);
        }
        if ctx.whole_tab && details["integrationOnly"] != true {
            row["aside"] = json!(if tags.is_empty() { "My bots".to_owned() } else { tags.join(" · ") });
        }
        if !tags.is_empty() { row["tags"] = json!(tags); }
        if state.paused_items.contains_key(&item.id) {
            row["badge"] = json!({"words":"Paused","tone":"warning"});
        }
        row
    };
    let rows = known.items.iter().map(item_row).collect::<Vec<_>>();
    let mut list = json!({"id":"items","title":"Items","kind":"list","items":rows,"add":add_menu(&known,&computer,local_caller),
        "empty":format!("Keep website sign-ins, API keys, SSH keys, files and secret notes here so your bots can use them on {computer} and your other computers.")});
    // (Empty: what it's for, then Add…, and from the app on this computer, an import.)
    let mut first_steps = vec![json!({"id":"add","title":"Add…","style":"primary","menu":list["add"]["menu"].clone()})];
    if local_caller {
        first_steps.push(json!({"id":"import","title":"Import from a Password Manager…","sheet":"vault-import"}));
    }
    list["emptyActions"] = json!(first_steps);
    let count = known.items.len();
    if count >= SEARCHED_FROM {
        list["count"] = json!(count);
        list["search"] = json!({"placeholder":"Search items…","empty":"Nothing in the Vault matches “{query}”."});
    }
    let kinds = FILTERS.iter().filter(|(id, _)| known.items.iter().any(|item| kind_of(item).1 == *id)).collect::<Vec<_>>();
    if !ctx.whole_tab && kinds.len() >= 2 && count >= FILTERED_FROM {
        let mut filters = vec![json!({"id":"all","title":"All"})];
        filters.extend(kinds.into_iter().map(|(id, title)| json!({"id":id,"title":title})));
        list["filters"] = json!(filters);
    }
    let mut items_card = vec![list];
    let mut token_titles = BTreeMap::new();
    let mut details = known.status.clone();
    if !ctx.searching && !ctx.quiet && ctx.vault_action.is_none() {
        match ctx.detail("kuvo/marketplace/tokens").await {
            Some(Ok(kept)) => {
                let tokens = kept["tokens"].as_array().cloned().unwrap_or_default();
                token_titles = tokens.iter().map(|k| (text(&k["app"]).to_owned(),text(&k["title"]).to_owned())).collect();
                if ctx.whole_tab {
                    for token in tokens.iter().filter(|token| token["refused"] == true) {
                        let mut row = integration_row(token,local_caller);
                        row["title"] = json!(format!("{} refused Kuvo’s sign-in",text(&token["title"])));
                        row["line"] = json!("Agents can’t use it until you sign in again.");
                        row["actions"] = json!([]);
                        row.as_object_mut().unwrap().shift_remove("badge");
                        items_card.push(row);
                    }
                } else {
                    // Older section readers can still open their token sheets.
                    let items = integration_rows(&ctx.settings.vault, &tokens, local_caller).await;
                    if !items.is_empty() {
                        let title = if items.len() == 1 { "1 integration token".to_owned() } else { format!("{} integration tokens",items.len()) };
                        items_card.push(json!({"id":"integration-tokens","title":title,"kind":"list","items":items,"folded":true,"aside":"Managed in Integrations","empty":"No integration tokens."}));
                    }
                }
            }
            Some(Err(why)) => details.push(status("tokens","Integrations",Some(&why))),
            None => details.push(status("tokens","Integrations",None)),
        }
    }
    let mut card = group("items", items_card);
    card["title"] = json!("Items");
    groups.push(card);
    if !ctx.whole_tab { notes.push(json!({"words":kept_words(state,&computer),"tone":"quiet"})); }
    if state.made {
        let mut pause = group("pause", vec![
            json!({"id":"pause","title":"Pause Agents’ Use","line":"Stops bots from using the Vault. Computers that are away stop when they reconnect.","kind":"switch","value":state.paused,"can":true}),
        ]);
        pause["title"] = json!("Agents’ Access");
        groups.push(pause);
        // Export: only from the app on this computer, where the file is written.
        if local_caller && count > 0 {
            let mut export = group("export", vec![json!({"id":"export","title":"Export Items","kind":"actions",
                "line":"Save your items to a file in Bitwarden’s format, which other password managers and Kuvo can import.",
                "actions":[{"id":"export","title":"Export…","sheet":"vault-export"}]})]);
            export["title"] = json!("Export");
            groups.push(export);
        }
        let items=known.activity.iter().map(|entry|{
            let mut entry=entry.clone();if entry.get("botName").is_none()&&let Some(bot)=known.bots.iter().find(|b|entry["bot"]==b.id){entry["botName"]=json!(bot.name);}
            if let Some(name)=entry["itemName"].as_str().and_then(|name|token_name(name,&token_titles)){entry["itemName"]=json!(name);}
            let when=entry["at"].as_i64().and_then(|at|jiff::Timestamp::from_millisecond(at).ok()).map(|at|{let at=at.to_zoned(zone.clone());format!("{}, {}",capitalized(&day_words(at.clone(),&now)),at.strftime("%-I:%M %p"))}).unwrap_or_default();
            let line=std::iter::once(when).chain(entry["computer"].as_str().map(str::to_owned)).chain(entry["why"].as_str().map(str::to_owned)).filter(|s|!s.is_empty()).collect::<Vec<_>>().join(" · ");
            let mut row=json!({"id":format!("activity-{}",text(&entry["id"])),"title":activity_sentence(&entry),"line":line,"kind":"status"});
            if entry["what"]=="refused"&&!matches!(text(&entry["how"]),"no grant"|"autopilot"){row["tone"]=json!("warning");}row
        }).collect::<Vec<_>>();
        let waiting = details.iter().any(|row| text(&row["id"]).starts_with("activity-"));
        if !items.is_empty() || (ctx.whole_tab && !waiting && ctx.vault_action.is_none()) {
            let mut list = json!({"id":"activity","title":"Activity","kind":"list","empty":"Nothing used yet.","items":items});
            if ctx.whole_tab {
                list["folded"] = json!(true);
                list["line"] = if list["items"][0].is_null() { json!("Nothing used yet.") } else {
                    json!(format!("{} · {}",text(&list["items"][0]["title"]),text(&list["items"][0]["line"])))
                };
            }
            if list["items"].as_array().is_some_and(|items| items.len() > 6) {
                list["search"] = json!({"placeholder":"Search the activity","empty":"No activity matches “{query}”."});
            }
            let mut card = group("activity", vec![list]);
            card["title"] = json!("Activity");
            groups.push(card);
        }
    }
    if !details.is_empty() { groups.push(group("details",details)); }
    let mut page = page("vault", "Vault", groups);
    if known.bots_ready && !known.bots.is_empty() {
        page["bots"] = known.listed();
    }
    if !notes.is_empty() {
        page["notes"] = json!(notes);
    }
    page
}

struct Checked {
    answer: Value,
    given: Option<Value>,
}
struct Check {
    fields: Vec<Value>,
    ready: bool,
    /// Whether what's missing is said: when a save is refused, and in Edit, where it was taken out.
    /// An add sheet's empty fields only keep Save off, as their titles already say what goes there.
    says_missing: bool,
}
impl Check {
    fn missing(&mut self, id: &str, words: &str) {
        self.ready = false;
        if self.says_missing {
            self.say(id, words, "quiet");
        }
    }
    fn say(&mut self, id: &str, words: impl Into<String>, tone: &str) {
        self.fields
            .push(json!({"id":id,"words":words.into(),"tone":tone}));
        if tone == "warning" {
            self.ready = false;
        }
    }
    fn secret(
        &mut self,
        values: &Map<String, Value>,
        typed: &Value,
        id: &str,
        field: &str,
        kind: Kind,
        required: bool,
    ) -> Option<Value> {
        let secret = text(&typed[id]);
        if secret.is_empty() {
            if required {
                self.missing(
                    id,
                    match kind {
                        Kind::Note => "What it says.",
                        Kind::Login => "Its password.",
                        _ => "Its value.",
                    },
                );
            }
            return None;
        }
        if secret.chars().count() < 4 {
            self.say(
                id,
                "A value needs at least 4 characters, so Kuvo can hide it in what commands print.",
                "warning",
            );
            return None;
        }
        if values.contains_key(field) {
            self.say(id, format!("{field} is given twice."), "warning");
            return None;
        }
        Some(json!(secret))
    }
    fn answer(&self) -> Value {
        json!({"fields":self.fields,"ready":self.ready})
    }
}
fn checked(known: &Facts, item: Option<&Item>, values: &Value, submit: bool) -> Checked {
    let mut check = Check {
        fields: vec![],
        ready: true,
        says_missing: submit || item.is_some(),
    };
    let Some(kind) = item
        .map(|i| i.kind)
        .or_else(|| serde_json::from_value::<Kind>(values["kind"].clone()).ok())
    else {
        return Checked {
            answer: json!({"fields":[{"id":"kind","words":"Pick what it is.","tone":"warning"}],"ready":false}),
            given: None,
        };
    };
    let name = text(&values["name"]).trim();
    if name.is_empty() {
        check.missing("name", "Give it a name.");
    } else if known.items.iter().any(|other| {
        item.is_none_or(|i| i.id != other.id) && other.name.to_lowercase() == name.to_lowercase()
    }) {
        check.say(
            "name",
            format!("There’s an item called “{name}” already."),
            "warning",
        );
    }
    let site_field = if kind == Kind::Login { "site" } else { "hosts" };
    let mut sites = Vec::new();
    if matches!(kind, Kind::Login | Kind::Key) {
        for typed in text(&values[site_field])
            .split(|c: char| c.is_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
        {
            if let Some(site) = site_of(typed) {
                if !sites.contains(&site) {
                    sites.push(site);
                }
            } else {
                check.say(
                    site_field,
                    format!(
                        "“{}” isn’t a site.",
                        typed.chars().take(80).collect::<String>()
                    ),
                    "warning",
                );
            }
        }
        if kind == Kind::Login
            && sites.is_empty()
            && !check.fields.iter().any(|f| f["id"] == "site")
        {
            check.missing("site", "The site it’s for, like github.com.");
        }
    }
    let mut given = json!({"kind":kind_id(kind),"name":name,"sites":sites,"username":if kind==Kind::Login{text(&values["username"]).trim()}else{""}});
    if values["onlyHere"].is_boolean() { given["onlyHere"] = values["onlyHere"].clone(); }
    let ssh = kind == Kind::Key && (item.is_some_and(|i|i.ssh_public_key.is_some()) || (item.is_none() && values["keySource"].is_string()));
    if ssh {
        let private = text(&values["private_key"]);
        let mut secrets = json!({});
        if values["keySource"] == "generate" && item.is_none() { given["generate"] = json!("ed25519"); }
        else if !private.is_empty() { secrets["private_key"] = json!(private); }
        else if item.is_none() { check.missing("private_key", "Paste a private key."); }
        given["values"] = secrets;
        return Checked { answer: check.answer(), given: check.ready.then_some(given) };
    }
    if kind == Kind::Login {
        given["signInOnly"] = json!(values["signInOnly"].as_bool().unwrap_or_else(||item.is_none_or(|i|i.only_for_signing_in())));
    }
    if kind == Kind::Note {
        given["readable"] = json!(values["readable"] == true);
    }
    let mut secrets = Map::new();
    let first = match kind {
        Kind::Login => Some("password"),
        Kind::Key => Some("value"),
        Kind::Note => Some("text"),
        _ => None,
    };
    if let Some(first) = first
        && let Some(secret) = check.secret(&secrets, values, first, first, kind, item.is_none())
    {
        secrets.insert(first.into(), secret);
    }
    if kind == Kind::Key {
        let removed = text(&values["remove"]);
        for field in item
            .into_iter()
            .flat_map(|i| i.fields.iter())
            .filter(|f| f.as_str() != "value")
        {
            let id = format!("field-{field}");
            if field == removed {
                if !text(&values[&id]).is_empty() {
                    check.say(
                        &id,
                        format!(
                            "{} is being removed: leave it empty, or don’t remove it.",
                            label(field)
                        ),
                        "warning",
                    );
                } else {
                    secrets.insert(field.clone(), Value::Null);
                }
            } else if let Some(secret) = check.secret(&secrets, values, &id, field, kind, false) {
                secrets.insert(field.clone(), secret);
            }
        }
        for pair in values["more"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p.is_object())
        {
            let key = text(&pair["key"]).trim();
            let typed = text(&pair["value"]);
            if key.is_empty() && typed.is_empty() {
                continue;
            }
            let field = key.to_lowercase().replace(' ', "_");
            let valid = field.len() <= 40
                && field
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_lowercase())
                && field
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
            if field.is_empty() {
                check.say("more", "Give each value a name.", "warning");
            } else if !valid {
                check.say("more",format!("{} isn’t a field’s name: lowercase letters, digits and _, starting with a letter.",field.chars().take(40).collect::<String>()),"warning");
            } else if field == "value"
                || secrets.contains_key(&field)
                || item.is_some_and(|i| i.fields.contains(&field))
            {
                check.say("more", format!("{field} is given twice."), "warning");
            } else if typed.is_empty() {
                check.say("more", format!("Give {field} a value."), "warning");
            } else if typed.chars().count() < 4 {
                check.say(
                    "more",
                    "A value needs at least 4 characters, so Kuvo can hide it in what commands print.",
                    "warning",
                );
            } else {
                secrets.insert(field, json!(typed));
            }
        }
    }
    if kind == Kind::File {
        let file = &values["file"];
        let data = file["data"].as_str();
        let size = data
            .map(|s| {
                (s.len() * 3 / 4).saturating_sub(s.bytes().rev().take_while(|b| *b == b'=').count())
                    as f64
            })
            .or_else(|| file["size"].as_f64());
        if size.is_none() || submit && data.is_none() && item.is_none() {
            if item.is_none() {
                check.missing("file", "Choose the file.");
            }
        } else if size.is_some_and(|s| s > 700_000.0) {
            check.say(
                "file",
                "That file is too big for the Vault (at most about 700 KB).",
                "warning",
            );
        } else if size == Some(0.0) {
            check.say("file", "That file is empty.", "warning");
        } else {
            if let Some(name) = std::path::Path::new(text(&file["name"]).trim())
                .file_name()
                .filter(|n| !n.is_empty())
            {
                given["fileName"] = json!(name.to_string_lossy());
            }
            if let Some(data) = data {
                secrets.insert("file".into(), json!(data));
            }
        }
    }
    given["values"] = Value::Object(secrets);
    Checked {
        answer: check.answer(),
        given: check.ready.then_some(given),
    }
}
fn form_refusal(check: &Value) -> Refusal {
    let fields = check["fields"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let words = fields
        .iter()
        .find(|f| f["tone"] == "warning")
        .or_else(|| fields.first())
        .and_then(|f| f["words"].as_str())
        .unwrap_or("Fill in what it needs first.");
    Refusal::json(
        StatusCode::BAD_REQUEST,
        json!({"message":words,"fields":fields}),
    )
}
async fn item_refused(result: Result<Value, Refusal>, kind: Kind) -> Result<(), Refusal> {
    match result {
        Ok(_) => Ok(()),
        Err(error) => {
            let reply = error.reply();
            let status = reply.status;
            let body = reply
                .body
                .collect()
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b.to_bytes()).ok())
                .unwrap_or_default();
            let why = body["message"].as_str().unwrap_or_default();
            let field = if why.contains("item called") {
                Some("name")
            } else if why.contains("site") {
                Some(if kind == Kind::Login { "site" } else { "hosts" })
            } else {
                None
            };
            if let Some(field) = field {
                Err(Refusal::json(
                    StatusCode::BAD_REQUEST,
                    json!({"message":why,"fields":[{"id":field,"words":why,"tone":"warning"}]}),
                ))
            } else {
                Err(Refusal::json(status, body))
            }
        }
    }
}
pub async fn change(ctx: &Context, at: &Value, value: &Value) -> Result<(), Refusal> {
    if at["id"] != "pause" {
        return Err(bad("That isn't something to change."));
    }
    if value != &at["value"] {
        ctx.ask(
            Method::POST,
            "kuvo/vault/pause",
            Some(json!({"paused":value==true})),
        )
        .await?;
    }
    Ok(())
}
fn encoded(id: &str) -> String {
    percent_encoding::utf8_percent_encode(id, percent_encoding::NON_ALPHANUMERIC).to_string()
}
/// The kind a list's add sheet adds (an older app's Add Sign-in, or SSH Keys' own, too).
fn adding(id: &str, action: &str) -> Option<Adds> {
    match (id, action) {
        ("items", "add") => Some(Adds::SignIn),
        ("ssh-keys", "add") => Some(Adds::SshKey),
        ("items", action) => Adds::of_action(action),
        _ => None,
    }
}
/// An add sheet's values as the item the vault adds, who may use it with it.
fn add_given(known: &Facts, adds: Adds, values: &Value) -> Result<Value, Refusal> {
    let mut values = values.clone();
    adds.kind(&mut values);
    let checked = checked(known, None, &values, true);
    let mut given = checked.given.ok_or_else(|| form_refusal(&checked.answer))?;
    if text(&given["username"]).is_empty() {
        given.as_object_mut().unwrap().shift_remove("username");
    }
    match chosen_who(known, &values) {
        Ok(Some(who)) => given["who"] = who,
        Ok(None) => {}
        Err(words) => return Err(Refusal::json(StatusCode::BAD_REQUEST, json!({"message":words,"fields":[{"id":"who","words":words,"tone":"warning"}]}))),
    }
    Ok(given)
}
async fn add_item(ctx: &Context, given: Value) -> Result<Value, Refusal> {
    let kind = serde_json::from_value::<Kind>(given["kind"].clone()).map_err(|_| bad("Pick what it is."))?;
    let added = ctx.ask(Method::POST, "kuvo/vault/items", Some(given)).await;
    let item = added.as_ref().ok().cloned().unwrap_or_default();
    item_refused(added, kind).await?;
    Ok(item)
}
/// Rebuilds the damaged Vault, once the person said yes. (What went wrong is in the log.)
async fn rebuild(ctx: &Context) -> Result<(), Refusal> {
    let Err(error) = ctx.ask(Method::POST, "kuvo/vault/rebuild", Some(json!({"confirm":true}))).await else { return Ok(()) };
    let reply = error.reply();
    let status = reply.status;
    let said = reply.body.collect().await.ok().and_then(|body| serde_json::from_slice::<Value>(&body.to_bytes()).ok()).unwrap_or_default();
    eprintln!("Kuvo could not rebuild the Vault: {}", text(&said["message"]));
    let then = if kuvo_store::kuvo_updates::on_trial(&ctx.settings.home) { "Try again once Kuvo has finished updating." } else { "Try again in a moment." };
    Err(refused(status, format!("The Vault couldn’t be rebuilt. {then}")))
}
pub async fn act(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Result<(), Refusal> {
    let known = facts(ctx, false).await?;
    let id = text(&at["id"]);
    let form = &action["form"];
    let action = text(&action["id"]);
    if (id == "items" && action == "import") || (id == "export" && action == "export") {
        // COMPAT(2027-03-11): (An app from before these sheets presses them as actions: they're the app's own.)
        // Goes when all supported peers, clients and rollback releases use the replacement.
        return Err(refused(StatusCode::CONFLICT, "Update Kuvo on this computer to do this here."));
    }
    if id == damaged::VAULT && action == damaged::REBUILD {
        return rebuild(ctx).await;
    }
    if let Some(adds) = adding(id, action) {
        let given = add_given(&known, adds, values)?;
        return add_item(ctx, given).await.map(drop);
    }
    if let Some(id) = id.strip_prefix("ask-") {
        let Some(ask) = known.asks.iter().find(|a| a["id"] == id) else {
            return Err(stale(read(ctx).await));
        };
        let mut body = json!({"answer":action});
        match action {
            "no" | "once" => {}
            "always" => {
                if !may_always(ask) {
                    return Err(refused(
                        StatusCode::FORBIDDEN,
                        "This one can only be allowed once.",
                    ));
                }
                if !confirms(ctx) {
                    return Err(refused(StatusCode::FORBIDDEN, CANT_CONFIRM));
                }
            }
            "give" if values.get("item").is_none() => {
                // What it asked for, added from its sheet with who may use it, then given once to
                // the one that asked: a bot where it's among those chosen (one of some, or one of
                // My Bots), a conversation always (nobody's chosen for one: Give… is its answer).
                let adds = ask["wantKind"].as_str().and_then(Adds::of_asked).unwrap_or(Adds::ApiKey);
                let given = add_given(&known, adds, values)?;
                let allowed = gives_to_asker(ask, &given["who"]);
                let added = add_item(ctx, given).await?;
                if !allowed {
                    return Ok(());
                }
                body = json!({"answer":"once","item":added["item"]["id"]});
            }
            "give" => {
                if !known.items.iter().any(|i| values["item"] == i.id) {
                    return Err(Refusal::json(
                        StatusCode::BAD_REQUEST,
                        json!({"message":"Pick an item to give.","fields":[{"id":"item","words":"Pick an item to give.","tone":"warning"}]}),
                    ));
                }
                let always = values["how"] == "always";
                if always && !may_always(ask) {
                    return Err(refused(
                        StatusCode::FORBIDDEN,
                        "This one can only be given once.",
                    ));
                }
                if always && !confirms(ctx) {
                    return Err(refused(StatusCode::FORBIDDEN, CANT_CONFIRM));
                }
                body = json!({"answer":if always{"always"}else{"once"},"item":values["item"]});
            }
            _ => return Err(no_action()),
        }
        let result = ctx
            .ask(
                Method::POST,
                &format!("kuvo/vault/asks/{}", encoded(id)),
                Some(body),
            )
            .await;
        if let Err(error) = result {
            let reply = error.reply();
            if reply.status == StatusCode::NOT_FOUND {
                return Err(stale(read(ctx).await));
            }
            let status = reply.status;
            let body = reply
                .body
                .collect()
                .await
                .ok()
                .and_then(|b| serde_json::from_slice::<Value>(&b.to_bytes()).ok())
                .unwrap_or_default();
            return Err(Refusal::json(status, body));
        }
        return Ok(());
    }
    if let Some(who) = id.strip_prefix("paused-").filter(|_| action == "go-on") {
        ctx.ask(
            Method::POST,
            "kuvo/vault/pause",
            Some(json!({"paused":false,"bot":who})),
        )
        .await?;
        return Ok(());
    }
    let id = id.strip_prefix("item-").ok_or_else(no_action)?;
    let Some(item) = known.items.iter().find(|i| i.id == id) else {
        return Err(stale(read(ctx).await));
    };
    let details = &known.item_details[&item.id];
    if details["integrationOnly"] == true {
        if !details["integrations"].is_array() || !matches!(action, "edit" | "delete") {
            return Err(refused(StatusCode::CONFLICT, CHANGED_SINCE));
        }
        // The row was read for this action. Compare its stamped edit even
        // when deleting, so a newly linked integration needs fresh consent.
        if let Some(edit) = kit::find_action(at, "edit")
            && !kit::form_still_current(&edit["form"],edit_stamp(item,details)) {
            return Err(refused(StatusCode::CONFLICT, CHANGED_SINCE));
        }
    }
    // Only another computer keeps it (#5646): its edit and delete go there, through the vault's
    // route; who can use it is set where it's held.
    let elsewhere = item.only_on_computer.as_deref().is_some_and(|key| key != "here" && Some(key) != known.computer_key.as_deref());
    if elsewhere && !matches!(action, "edit" | "delete") {
        return Err(refused(StatusCode::FORBIDDEN, "Who can use it can’t be changed from here yet."));
    }
    let route = format!("kuvo/vault/items/{}", encoded(id));
    match action {
        "edit" => {
            // A direct Vault write can race the settings page read, then again
            // while we compare unchanged fields. Check both snapshots.
            if !kit::form_still_current(form, edit_stamp(item,&known.item_details[&item.id])) {
                return Err(refused(StatusCode::CONFLICT, CHANGED_SINCE));
            }
            let checked = checked(&known, Some(item), values, true);
            let given = checked.given.ok_or_else(|| form_refusal(&checked.answer))?;
            let mut changes = Map::new();
            for (field, value) in given["values"].as_object().into_iter().flatten() {
                if value.is_string()
                    && !elsewhere
                    && item.fields.contains(field)
                    && let Ok(same) = ctx
                        .ask(
                            Method::POST,
                            &format!("{route}/same"),
                            Some(json!({"values":{field:value}})),
                        )
                        .await
                    && same["same"] == true
                {
                    continue;
                }
                changes.insert(field.clone(), value.clone());
            }
            let mut body = json!({});
            if !elsewhere && given["onlyHere"].is_boolean() && given["onlyHere"] != item.only_on_computer.is_some() { body["onlyHere"] = given["onlyHere"].clone(); }
            if given["name"] != item.name {
                body["name"] = given["name"].clone();
            }
            if item.ssh_public_key.is_none() && matches!(item.kind, Kind::Login | Kind::Key) && given["sites"] != json!(item.sites) {
                body["sites"] = given["sites"].clone();
            }
            if item.kind == Kind::Login {
                if given["username"] != item.username.as_deref().unwrap_or_default() {
                    body["username"] = given["username"].clone();
                }
                if given["signInOnly"] != item.only_for_signing_in() {
                    body["signInOnly"] = given["signInOnly"].clone();
                }
            }
            if item.kind == Kind::Note && given["readable"] != (item.readable == Some(true)) {
                body["readable"] = given["readable"].clone();
            }
            if item.kind == Kind::File
                && given["fileName"].is_string()
                && given["fileName"].as_str() != item.file_name.as_deref()
            {
                body["fileName"] = given["fileName"].clone();
            }
            if !changes.is_empty() {
                body["values"] = Value::Object(changes);
            }
            if body.as_object().is_some_and(|b| b.is_empty()) {
                return Ok(());
            }
            body["expectedChanged"] = json!(item.changed);
            item_refused(ctx.ask(Method::PATCH, &route, Some(body)).await, item.kind).await
        }
        "who" => {
            let grants = known
                .grants
                .iter()
                .filter(|g| g.item == id)
                .collect::<Vec<_>>();
            let only_here = known.items.iter().any(|item| item.id == id && kept_only_here(&known, item));
            let mut wanted = Vec::<(Who, String)>::new();
            for (field, value) in values.as_object().into_iter().flatten() {
                if field == "add-bot" || field == "paused" || field.starts_with("remote-project-") {
                    continue;
                }
                let who = if field == "bots" {
                    Some(Who::Bots { bots: true })
                } else if field == "everyone" {
                    Some(Who::Everyone { everyone: true })
                } else if let Some(bot) = field.strip_prefix("bot-") {
                    Some(Who::Bot { bot: bot.into() })
                } else {
                    field
                        .strip_prefix("project-")
                        .filter(|p| {
                            grants
                                .iter()
                                .any(|g| matches!(&g.who,Who::Project{project}if project==p) && g.computer.as_deref().is_none_or(|key| Some(key)==known.computer_key.as_deref()))
                        })
                        .map(|project| Who::Project {
                            project: project.into(),
                        })
                };
                let Some(who) = who else {
                    return Err(bad("That isn't someone it can be given to."));
                };
                let how = text(value);
                if !matches!(how, "own" | "ask" | "no") {
                    return Err(bad("That isn't someone it can be given to."));
                }
                let now = how_of(&grants, &who, known.computer_key.as_deref());
                if how == now { continue; }
                if how != "no" && let Who::Bot { bot } = &who {
                    let Some(bot) = known.bot(bot) else { return Err(not_listed(ctx, &known).await) };
                    if let Some(words) = only_here.then(|| cant_reach(&[bot])).flatten() {
                        return Err(bad(words));
                    }
                }
                if needs_confirmation(&grants, now, how) && !confirms(ctx) {
                    return Err(refused(StatusCode::FORBIDDEN, CANT_CONFIRM));
                }
                wanted.push((who, how.into()));
            }
            let more = text(&values["add-bot"]);
            if !more.is_empty() && more != "none" {
                if !confirms(ctx) {
                    return Err(refused(StatusCode::FORBIDDEN, CANT_CONFIRM));
                }
                let Some(bot) = known.bot(more) else { return Err(not_listed(ctx, &known).await) };
                if let Some(words) = only_here.then(|| cant_reach(&[bot])).flatten() {
                    return Err(bad(words));
                }
                let who = Who::Bot { bot: more.into() };
                if how_of(&grants, &who, known.computer_key.as_deref()) == "no" && !wanted.iter().any(|(w, _)| *w == who) {
                    wanted.push((who, "ask".into()));
                }
            }
            for (who, how) in wanted {
                ctx.ask(Method::POST,"kuvo/vault/grants",Some(json!({"item":id,"who":who,"how":if how=="no"{Value::Null}else{json!(how)}}))).await?;
            }
            if let Some(paused) = values["paused"].as_bool().filter(|paused| *paused != known.state.paused_items.contains_key(id)) {
                ctx.ask(Method::POST,"kuvo/vault/pause",Some(json!({"item":id,"paused":paused}))).await?;
            }
            Ok(())
        }
        "delete" => {
            // (Removed where it's held, by that computer; one that isn't answering keeps it.)
            let route = if elsewhere { format!("{route}?holder=1") } else { route };
            ctx.ask(Method::DELETE, &route, None).await?;
            Ok(())
        }
        _ => Err(no_action()),
    }
}
async fn checked_form(ctx: &Context, known: &Facts, item: Option<&Item>, values: &Value) -> Value {
    let mut result = checked(known, item, values, false).answer;
    let private = text(&values["private_key"]);
    // Only the SSH private key field opts into unmasked checks. Older
    // clients send bullets; never pretend those have been validated.
    let pasted_ssh = item.map(|i|i.ssh_public_key.is_some()).unwrap_or_else(|| values["kind"] == "key" && values["keySource"] == "paste");
    if pasted_ssh && !private.is_empty() && !private.chars().all(|c| c == '•') {
        match ctx.ask(Method::POST, "kuvo/vault/ssh-key/check", Some(json!({"privateKey":private}))).await {
            Ok(key) => {
                let words = format!("{} key ({} bits) · {}", text(&key["sshKeyType"]), key["sshKeyBits"].as_u64().unwrap_or_default(),text(&key["sshFingerprint"]));
                result["fields"].as_array_mut().expect("fields").push(json!({"id":"private_key","words":words,"tone":"good"}));
            }
            Err(e) => {
                let words = super::pages::said(e, "This key couldn’t be read.").await;
                result["fields"].as_array_mut().expect("fields").push(json!({"id":"private_key","words":words,"tone":"warning"}));
                result["ready"] = json!(false);
            }
        }
    }
    result
}

pub async fn check(ctx: &Context, at: &Value, action: &Value, values: &Value) -> Value {
    let id = text(&at["id"]);
    if id.starts_with("item-") && action["id"] == "who" {
        return access_check(values);
    }
    let Ok(known) = facts(ctx, false).await else {
        return json!({"fields":[],"ready":false});
    };
    let asked = id.strip_prefix("ask-").and_then(|ask| known.asks.iter().find(|a| a["id"] == ask)).filter(|_| action["id"] == "give" && values.get("item").is_none());
    let adds = adding(id, text(&action["id"])).or_else(|| asked.map(|ask| ask["wantKind"].as_str().and_then(Adds::of_asked).unwrap_or(Adds::ApiKey)));
    if let Some(adds) = adds {
        let mut values = values.clone();
        adds.kind(&mut values);
        let mut answer = checked_form(ctx, &known, None, &values).await;
        if let Err(words) = chosen_who(&known, &values) {
            answer["fields"].as_array_mut().expect("fields").push(json!({"id":"who","words":words,"tone":if values["who"]=="some"&&values["bots"].as_array().is_some_and(|bots|!bots.is_empty()){"warning"}else{"quiet"}}));
            answer["ready"] = json!(false);
        }
        // A file's name, as its item's where none is typed yet.
        if adds == Adds::File && text(&values["name"]).trim().is_empty()
            && let Some(name) = values["file"]["name"].as_str().filter(|name| !name.is_empty()) {
            answer["values"] = json!({"name":name});
        }
        return answer;
    }
    if let Some(id) = id.strip_prefix("item-").filter(|_| action["id"] == "edit") {
        return if let Some(item) = known.items.iter().find(|i| i.id == id) {
            let mut answer = checked_form(ctx,&known,Some(item),values).await;
            // Kept only here from now on: whom that takes it from.
            let bots = known.grants.iter().filter(|grant| grant.item == id).filter_map(|grant| match &grant.who { Who::Bot { bot } => known.bot(bot), _ => None }).collect::<Vec<_>>();
            if values["onlyHere"] == true && item.only_on_computer.is_none() && let Some(words) = cant_reach(&bots) {
                answer["fields"].as_array_mut().expect("fields").push(json!({"id":"onlyHere","words":words,"tone":"warning"}));
            }
            answer
        } else {json!({"fields":[],"ready":false})};
    }
    if action["id"] == "give" {
        return json!({"fields":[],"ready":known.items.iter().any(|i|values["item"]==i.id)});
    }
    json!({"fields":[],"ready":true})
}

pub(super) const VAULTS: &str = "The Vault is the person’s: Settings › Vault. vault_items lists what you may use, and vault_ask asks for what’s missing.";

/// What an agent may do here by itself (`marks`). Anything not named asks the person.
pub(super) const MARKS: &[Marked] = &[
    never("*", None, VAULTS),
    never("*", Some("*"), VAULTS),
];

#[cfg(test)]
mod tests {
    use super::*;

    fn state(kept: Value) -> State {
        let mut state = json!({"made":true,"locked":false,"paused":false,"pausedBots":{},"agents":true});
        state.as_object_mut().unwrap().extend(kept.as_object().unwrap().clone());
        serde_json::from_value(state).unwrap()
    }

    #[tokio::test]
    async fn replacing_a_token_in_place_changes_its_show_revision_even_with_a_cached_listing() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path();
        let vault = crate::vault::Resident::new_fixture(home, home.into(), home, None);
        let item = vault.with_vault(|v| {
            v.make()?;
            let given = json!({"kind":"key","name":"Marketplace · stats · 0123456789abcdef","values":{"token":"fixture-first"}});
            v.add(given.as_object().unwrap().clone(), 10)
        }).await.unwrap();
        let tokens = [json!({"app":"stats","title":"Stats","auth":"token","computer":"k1","computerName":"Desk","here":true,"item":item.id})];
        let form = |rows: Vec<Value>| super::super::kit::row(rows[0].clone())["actions"][0]["form"].clone();
        let opened = form(integration_rows(&vault, &tokens, true).await);
        assert!(opened["fields"][0]["shows"].is_object());
        assert_eq!(opened, form(integration_rows(&vault, &tokens, true).await));
        vault.with_vault(move |v| {
            let given = json!({"values":{"token":"fixture-second"}});
            v.change(&item.id, given.as_object().unwrap().clone(), 10)
        }).await.unwrap();
        let now = form(integration_rows(&vault, &tokens, true).await);
        assert_eq!(opened["fields"], now["fields"]);
        assert_ne!(opened["revision"], now["revision"]);
        assert!(!now.to_string().contains("fixture-"));
        assert!(form(integration_rows(&vault, &tokens, false).await)["fields"][0]["shows"].is_null());
        let mut missing = tokens;
        missing[0]["item"] = json!("v_missing000");
        assert!(form(integration_rows(&vault, &missing, true).await)["fields"][0]["shows"].is_null());
    }

    /// An integration's token is listed by the integration and the computer keeping it, its value
    /// hidden; it opens its own sheet in the Vault, with nothing to change there (#5638).
    #[test]
    fn an_integration_token_row_names_its_computer_hides_its_value_and_opens_in_the_vault() {
        let kept = json!({"app":"github","title":"GitHub","auth":"token","computer":"k1","computerName":"Desk","here":false,"logo":"kuvo/marketplace/apps/github/logo"});
        let mut row = integration_row(&kept, true);
        let actions = row.as_object_mut().unwrap().remove("actions").unwrap();
        // (What an app from before its sheet reads: the integration, at that computer's row.)
        assert_eq!(row, json!({"id":"integration-github-k1","title":"GitHub","line":"Desk · Token ••••••••","kind":"open","integration":"github","integrationComputer":"k1",
            "badge":{"words":"Managed in Integrations","tone":"quiet"},"logo":"kuvo/marketplace/apps/github/logo"}));
        assert_eq!(actions.as_array().unwrap().len(), 1);
        assert!(only_shows("integration-github-k1", actions[0]["id"].as_str().unwrap()) && !only_shows("item-v_abcdefghij", "show"));
        assert_eq!((actions[0]["form"]["title"].as_str(), actions[0]["form"]["line"].as_str()), (Some("GitHub"), Some("Kept on Desk")));
        assert!(actions[0]["form"]["fields"][0]["can"]["why"].is_string(), "nothing to change here");
        let refused = integration_row(&json!({"app":"notion","title":"Notion","auth":"oauth","computer":"k2","computerName":"hetzner","here":true,"refused":true}), true);
        assert_eq!((refused["line"].as_str(), refused["tone"].as_str()), (Some("hetzner · Sign-in •••••••• · Notion refused it"), Some("warning")));
        assert!(refused.get("logo").is_none());
    }

    /// Two computers each keep a token for the same integration: each one's page reads only its
    /// own, for the app on that computer alone. The other computer's, an app elsewhere and a
    /// sign-in get no route to read and a plain reason.
    #[test]
    fn a_token_is_read_only_by_the_app_on_the_computer_that_keeps_it() {
        let kept = |computer: &str, here: bool, item: Option<&str>| {
            let mut kept = json!({"app":"github","title":"GitHub","auth":"token","computer":format!("{computer}-key"),"computerName":computer,"here":here});
            if let Some(item) = item { kept["item"] = json!(item); }
            kept
        };
        // (As the page carries it: with its revisions, and only a values route that's the vault's.)
        let field = |kept: &Value, local: bool| super::super::kit::row(integration_row(kept, local))["actions"][0]["form"]["fields"][0].clone();
        for (computer, item) in [("Studio", "v_studio0001"), ("Desk", "v_desk000001")] {
            let own = field(&kept(computer, true, Some(item)), true);
            assert_eq!(own["shows"], json!({"route":format!("kuvo/vault/items/{item}/values"),"field":"token","reason":"show the token for GitHub"}));
            assert!(own.get("value").is_none() && own.get("line").is_none());
            for hidden in [field(&kept(computer, true, Some(item)), false), field(&kept(computer, false, None), true), field(&kept(computer, false, None), false)] {
                assert!(hidden.get("shows").is_none(), "{hidden}");
                assert_eq!(hidden["line"], format!("Kept on {computer}, so it can’t be shown here."));
            }
        }
        // Named as another computer's, it's never read here, whatever else the list says.
        assert!(field(&kept("Desk", false, Some("v_desk000001")), true).get("shows").is_none());
        // Kept here, but its vault couldn't say where: said, not guessed.
        let unread = field(&kept("Studio", true, None), true);
        assert!(unread.get("shows").is_none() && unread["line"].as_str().unwrap().contains("couldn’t be read"));
        let mut sign_in = kept("Studio", true, Some("v_studio0001"));
        sign_in["auth"] = json!("oauth");
        let sign_in = field(&sign_in, true);
        assert!(sign_in.get("shows").is_none() && sign_in["line"].as_str().unwrap().contains("signed in through GitHub"));
    }

    /// A token looked at is named by its integration in the activity, not by its vault item's name.
    #[test]
    fn a_shown_token_is_named_by_its_integration_in_the_activity() {
        let titles = BTreeMap::from([("github".to_owned(), "GitHub".to_owned())]);
        assert_eq!(token_name("Marketplace · github · 0123456789abcdef", &titles).as_deref(), Some("GitHub token"));
        assert_eq!(token_name("Marketplace · linear · 0123456789abcdef", &titles).as_deref(), Some("linear token"));
        assert_eq!(token_name("Stripe", &titles), None);
    }

    #[test]
    fn the_page_says_where_each_computer_keeps_its_vault_key() {
        let says = |kept: Value, computer: &str| kept_words(&state(kept), computer);
        assert!(says(json!({"keyKept":"file","keyAccount":"root"}), "hetzner")
            .starts_with("Your Vault’s key is kept in a file only root can read on hetzner. Bots never see"));
        assert!(says(json!({"keyKept":"keychain"}), "this Mac").starts_with("Your Vault is kept in this Mac’s Keychain."));
        assert!(says(json!({"keyKept":"safe-store"}), "Desk").starts_with(if cfg!(target_os = "macos") { "Your Vault’s key is kept in Desk’s Keychain." } else if cfg!(windows) { "Your Vault’s key is kept in Windows’ protected storage for your account on Desk." } else { "Your Vault’s key is kept in Desk’s keyring." }));
        // An older computer says nothing of it.
        assert!(says(json!({}), "lokum").starts_with("Your Vault’s key is kept in each computer’s own safe store"));
    }

    fn facts(bots: &[(&str, &str)], grants: Value) -> Facts {
        Facts { state: state(json!({})), items: Vec::new(), grants: serde_json::from_value(grants).unwrap(), asks: Vec::new(), activity: Vec::new(),
            bots: bots.iter().map(|(id, name)| Bot { id: (*id).into(), name: (*name).into(), computer: None, unfinished: false, unlisted: false, look: Some(json!({"color":"sky","shape":"round","face":"calm"})) }).collect(),
            item_details: BTreeMap::new(), grant_details: Vec::new(), computer_key: None, status: Vec::new(), bots_ready:true, bots_missing: None, here: "This Mac".into() }
    }

    fn item(kind: &str, more: Value) -> Item {
        let mut item = json!({"id":"v_abcdefghij","kind":kind,"name":"Thing","sites":[],"fields":[],"created":0,"changed":0});
        item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        serde_json::from_value(item).unwrap()
    }

    #[test]
    fn marketplace_vault_header_edit_and_delete_show_all_current_uses() {
        let key = item("key",json!({"fields":["value"]}));
        let mut row = json!({"id":"item-v_abcdefghij","kind":"actions","actions":[
            {"id":"edit","form":{"fields":form_fields(Some(&key),"here",false)}},
            {"id":"who"},{"id":"delete","confirm":{}}
        ]});
        let mut details = json!({"integrationOnly":true,"integrations":[
            {"id":"stats","title":"Stats","url":"https://stats.example.com/mcp"},
            {"id":"reports","title":"Reports","url":"https://reports.example.com/mcp"}
        ]});
        show_key_uses(&mut row,&key,&details);
        let current = kit::row(row.clone());
        let form = &kit::find_action(&current,"edit").unwrap()["form"];
        let value = form["fields"].as_array().unwrap().iter().find(|f| f["id"] == "value").unwrap();
        assert_eq!(value["shows"]["route"], format!("kuvo/vault/items/{}/values", key.id));
        assert_eq!(value["shows"]["field"], "value");
        let confirm = &kit::find_action(&current,"delete").unwrap()["confirm"];
        assert!(kit::find_action(&current,"who").is_none());
        for app in details["integrations"].as_array().unwrap() {
            let destination = app["url"].as_str().unwrap();
            assert!(text(&form["note"]).contains(destination));
            assert!(text(&confirm["body"]).contains(destination));
        }
        assert!(kit::form_still_current(form,edit_stamp(&key,&details)));
        details["integrations"].as_array_mut().unwrap().pop();
        assert!(!kit::form_still_current(form,edit_stamp(&key,&details)));
        details["integrations"] = Value::Null;
        show_key_uses(&mut row,&key,&details);
        assert_eq!(row["actions"],json!([]));
    }

    /// A row says only what isn't the default: nothing for My Bots on their own, else who and
    /// whether it asks first (#5656).
    #[test]
    fn an_items_tags_say_only_what_isnt_the_default() {
        let thing = item("key", json!({}));
        let tags = |grants: Value| who_tags(&facts(&[("bot_mira", "Mira"), ("bot_herald", "Herald")], grants), &thing);
        assert!(tags(json!([{"item":"v_abcdefghij","who":{"bots":true},"how":"own","at":0}])).is_empty());
        assert_eq!(tags(json!([])), ["Only you"]);
        assert_eq!(tags(json!([{"item":"v_abcdefghij","who":{"bot":"bot_mira"},"how":"own","at":0}])), ["Mira"]);
        assert_eq!(tags(json!([{"item":"v_abcdefghij","who":{"bot":"bot_mira"},"how":"own","at":0},{"item":"v_abcdefghij","who":{"bot":"bot_herald"},"how":"ask","at":0}])), ["Asks first", "2 bots"]);
        assert_eq!(tags(json!([{"item":"v_abcdefghij","who":{"bots":true},"how":"ask","at":0}])), ["Asks first"]);
    }

    #[test]
    fn an_items_line_is_its_site_and_name_its_kind_or_its_file_and_size() {
        assert_eq!(quiet_line(&item("login", json!({"sites":["github.com"],"username":"octo@example.com"})), &json!({})), "github.com · octo@example.com");
        assert_eq!(quiet_line(&item("key", json!({})), &json!({})), "API key");
        assert_eq!(quiet_line(&item("file", json!({"fileName":"staging.env","fileSize":1234})), &json!({})), "staging.env · 1.2 KB");
        assert_eq!(quiet_line(&item("note", json!({})), &json!({})), "Secret note");
        assert_eq!(quiet_line(&item("key", json!({"sshPublicKey":"ssh-ed25519 AAAA"})), &json!({"sshKeyType":"Ed25519","sshFingerprint":"SHA256:abc"})), "Ed25519 · SHA256:abc");
        assert_eq!(size_words(640), "640 bytes");
        assert_eq!(size_words(4_800), "4.8 KB");
    }

    /// An add sheet's choice is sent as the add's `who`: none for My Bots (the main computer's
    /// default), `[]` for nobody, the bots picked for Only Some, which wants one at least.
    #[test]
    fn who_is_chosen_as_its_added() {
        let known = facts(&[("bot_mira", "Mira")], json!([]));
        assert_eq!(chosen_who(&known, &json!({"who":"bots"})), Ok(None));
        assert_eq!(chosen_who(&known, &json!({"who":"nobody"})), Ok(Some(json!([]))));
        assert_eq!(chosen_who(&known, &json!({"who":"some","bots":["bot_mira"]})), Ok(Some(json!([{"bot":"bot_mira"}]))));
        // Never silently change the audience of an open form if a bot disappears.
        assert!(chosen_who(&known, &json!({"who":"some","bots":["bot_mira","bot_gone"]})).is_err());
        assert!(chosen_who(&known, &json!({"who":"some","bots":[]})).is_err());
        // From an ask: only the bot that asked is chosen, first among the faces.
        let field = who_field(&facts(&[("bot_herald", "Herald"), ("bot_mira", "Mira")], json!([])), Adds::ApiKey, Some("bot_mira"));
        assert_eq!((field["value"].as_str(), field["many"]["value"].clone()), (Some("some"), json!(["bot_mira"])));
        // No bots at all: nothing to pick some from.
        let alone = who_field(&facts(&[], json!([])), Adds::Note, None);
        assert!(alone.get("many").is_none() && alone["choices"].as_array().unwrap().len() == 2);
    }

    /// Every bot of the setup can be picked, by the computer it lives on, and is on the page once: an
    /// item's form has only those that may use it. What may be missing is said, and what a bot can't
    /// use is neither offered nor taken (#7087, #7108).
    #[test]
    fn bots_of_every_computer_can_be_picked() {
        let mut known = facts(&[], json!([{"item":"v_abcdefghij","who":{"bot":"bot_far"},"how":"own","at":0},{"item":"v_abcdefghij","who":{"bot":"bot_gone"},"how":"own","at":0}]));
        let mut said = json!({"pendingComputers":[],"bots":[{"id":"bot_near","name":"helper"},{"id":"bot_zed","name":"Zed"}],"elsewhere":[
            {"id":"bot_far","name":"Helper","computer":"Mini","away":true},{"id":"bot_scout","name":"Scout","computer":"Server"},
            {"id":"bot_half","name":"Half","computer":"Mini","unfinished":true},{"id":"bot_gone","name":"Gone","computer":"Mini","unlisted":true}]});
        known.take_bots(&said, true);
        let listed = |known: &Facts| known.listed().as_array().unwrap().iter().map(|bot| [text(&bot["id"]), text(&bot["line"]), text(&bot["place"])].map(str::to_owned)).collect::<Vec<_>>();
        assert_eq!(listed(&known), [["bot_near", "This Mac", "This Mac"], ["bot_far", "Mini", "Mini"], ["bot_scout", "Server", "Server"], ["bot_zed", "", "This Mac"]]);
        let field = who_field(&known, Adds::ApiKey, Some("bot_scout"));
        assert_eq!(field["many"], json!({"id":"bots","on":"some","value":["bot_scout"],"choices":[{"id":"bot_scout","title":"Scout","face":{"bot":"bot_scout"}}],"all":true}), "an older app sees the one who asked");
        assert_eq!(who_field(&known, Adds::ApiKey, None)["many"]["choices"], json!([]));

        // An item's own sheet: a deleted one's access can only be taken away.
        let form = |known: &Facts, more: Value| {
            let form = who_form(known, &item("key", more), true);
            let rows = form["fields"].as_array().unwrap().iter().filter(|f| text(&f["id"]).starts_with("bot-"))
                .map(|f| (text(&f["id"])["bot-".len()..].to_owned(), f["line"].as_str().unwrap_or_default().to_owned(), f["choices"].as_array().unwrap().len())).collect::<Vec<_>>();
            (rows, form["rest"].clone())
        };
        let rows = |line: &str, choices: usize| [("bot_far", line, choices), ("bot_gone", "Deleted, or on a computer you removed", 2)].map(|(id, line, choices)| (id.to_owned(), line.to_owned(), choices)).to_vec();
        let choices = json!([{"id":"own","title":"Without asking","verified":true},{"id":"ask","title":"Ask each time","verified":true},{"id":"no","title":"Remove"}]);
        assert_eq!(form(&known, json!({})), (rows("Mini", 3), json!({"value":"no","choices":choices})));
        // Kept only here: another computer's bot isn't offered, and one that has it says why it can't use it,
        // and has it as it is or not at all.
        assert_eq!(form(&known, json!({"onlyOnComputer":"here"})), (rows("Mini, where this item isn’t", 2), json!({"value":"no","choices":choices,"here":true})));
        // (One the client can't confirm for isn't given to anyone more.)
        assert!(who_form(&known, &item("key", json!({})), false)["rest"]["can"]["why"].is_string());
        let picked = |only_here: bool, bots: &[&str]| chosen_who(&known, &json!({"who":"some","bots":bots,"onlyHere":only_here}));
        assert_eq!(picked(false, &["bot_far"]), Ok(Some(json!([{"bot":"bot_far"}]))));
        assert_eq!(picked(true, &["bot_near"]), Ok(Some(json!([{"bot":"bot_near"}]))));
        assert!(picked(true, &["bot_near", "bot_far"]).unwrap_err().starts_with("Helper lives on Mini"));
        assert!(picked(true, &["bot_scout", "bot_far"]).unwrap_err().starts_with("Scout and 1 more live on other computers"));
        assert!(picked(false, &["bot_gone"]).unwrap_err().contains("isn’t there any more"));
        // A name alone says its computer only where two share it.
        known.grants.truncate(1);
        assert_eq!(who_tags(&known, &item("key", json!({}))), ["Helper (Mini)"]);

        // A computer not heard yet, or a list that can't be read, is never drawn as all there is, and
        // a bot that isn't listed then isn't said to be gone.
        let mut known = known;
        let line = |known: &Facts| who_field(known, Adds::ApiKey, None)["many"]["line"].clone();
        let unlisted = |known: &Facts| chosen_who(known, &json!({"who":"some","bots":["bot_gone"]})).unwrap_err();
        said["pendingComputers"] = json!([{"key":"k1","name":"Desk"}]);
        known.take_bots(&said, true);
        assert_eq!(line(&known), "Desk hasn’t said yet which bots it has.");
        assert!(unlisted(&known).starts_with("Desk hasn’t said yet") && !unlisted(&known).contains("any more"));
        // With no bot here to pick, that's said on the field itself.
        let mut none = facts(&[], json!([]));
        none.take_bots(&json!({"pendingComputers":[{"key":"k1","name":"Desk"}],"bots":[],"elsewhere":[]}), true);
        let field = who_field(&none, Adds::ApiKey, None);
        assert!(field["many"].is_null() && text(&field["line"]).ends_with("Desk hasn’t said yet which bots it has."), "{field}");
        said["pendingComputers"] = json!([]);
        said.as_object_mut().unwrap().remove("elsewhere");
        known.take_bots(&said, true);
        assert!(line(&known).is_string());
        assert!(unlisted(&known).contains("can’t be listed right now") && !unlisted(&known).contains("any more"));
        known.take_bots(&said, false);
        assert!(line(&known).is_null(), "one computer alone has no others");
        assert!(listed(&known).iter().all(|bot| bot[1].is_empty() && bot[2].is_empty()));
    }

    /// Only what a change needs is read for it: My Bots and Nobody never wait for the list of bots.
    #[test]
    fn an_add_needs_the_bots_only_where_some_were_picked() {
        let needs = |row: &str, action: &str, values: Value| Needs::for_row(row, Some(action), &values).bots;
        for who in ["bots", "nobody"] {
            assert!(!needs("items", "add-key", json!({"who":who,"onlyHere":true})));
        }
        assert!(needs("items", "add-key", json!({"who":"some"})));
        assert!(needs("item-v_abcdefghij", "edit", json!({"onlyHere":true})) && !needs("item-v_abcdefghij", "edit", json!({"onlyHere":false})));
    }

    /// Add…'s kinds, as an empty list's first steps too, are actions a change can name, as a
    /// row's own are (#5656).
    #[test]
    fn adds_kinds_are_found_in_its_menu_and_in_an_empty_lists_first_steps() {
        let known = facts(&[("bot_mira", "Mira")], json!([]));
        let menu = add_menu(&known, "this Mac", true);
        let list = json!({"id":"items","revision":"r1","add":menu,"emptyActions":[{"id":"add","title":"Add…","menu":menu["menu"].clone()},{"id":"import","title":"Import"}],"items":[]});
        for kind in ["add-login", "add-key", "add-ssh", "add-file", "add-note"] {
            let action = super::super::kit::find_action(&list, kind).unwrap_or_else(|| panic!("{kind} in Add…"));
            assert!(action["form"].is_object());
        }
        let first_steps = json!({"id":"items","revision":"r1","emptyActions":[{"id":"add","menu":[{"id":"add-note","form":{"title":"Add Note","fields":[]}}]}],"items":[]});
        assert!(super::super::kit::find_action(&first_steps, "add-note").is_some());
        assert!(super::super::kit::find_action(&list, "nothing").is_none());
        // Add… turned off turns off each of its kinds.
        let mut off = list.clone();
        off["add"]["can"] = json!({"why":"Not now."});
        assert_eq!(super::super::kit::why_not_its_menu(&off, "add-key"), Some("Not now."));
        assert_eq!(super::super::kit::why_not_its_menu(&list, "add-key"), None);
    }

    /// #5844: Add…'s kinds are sheets of their own. What's added isn't held to the Items list's
    /// revision, which every item, grant and computer moves, nor to its own (an older app sends the
    /// list's): it goes on top of the Vault as it is. An edit is held to its own item's, so an edit
    /// of an item changed meanwhile is refused with the page as it is, and one of an item that
    /// didn't change isn't.
    #[test]
    fn an_add_is_never_stale_and_an_edit_only_when_its_item_changed() {
        use super::super::kit::{find_action, find_row, group, page, still_as_read};
        let known = facts(&[("bot_mira", "Mira")], json!([]));
        let vault = |items: &[Item]| {
            let rows = items.iter().map(|item| json!({"id":format!("item-{}",item.id),"title":item.name,"kind":"actions",
                "actions":[{"id":"edit","title":"Edit…","itemChanged":item.changed,"form":{"title":item.name,"submit":"Save","fields":form_fields(Some(item),"this Mac",false)}}]})).collect::<Vec<_>>();
            let mut list = json!({"id":"items","title":"Items","kind":"list","items":rows,"add":add_menu(&known,"this Mac",true)});
            list["emptyActions"] = json!([{"id":"add","title":"Add…","menu":list["add"]["menu"].clone()}]);
            page("vault", "Vault", vec![group("items", vec![list])])
        };
        let github = item("login", json!({"name":"GitHub","sites":["github.com"],"username":"octo@example.com"}));
        let stripe = item("key", json!({"id":"v_klmnopqrst","name":"STRIPE_TEST_KEY"}));
        let opened = vault(&[github.clone(), stripe.clone()]);
        // Meanwhile, elsewhere: GitHub's username changed, and a key was added.
        let mut changed = github.clone();
        changed.username = Some("hubot@example.com".into());
        let now = vault(&[changed, stripe.clone(), item("key", json!({"id":"v_uvwxyz0123","name":"OPENAI_TEST_KEY"}))]);
        let row = |page: &Value, id: &str| find_row(page, id).unwrap().clone();
        let (list_then, list_now) = (row(&opened, "items"), row(&now, "items"));
        assert_ne!(list_then["revision"], list_now["revision"], "the list moved");
        for kind in ["add-login", "add-key", "add-ssh", "add-file", "add-note"] {
            let sheet = |list: &Value| find_action(list, kind).unwrap()["form"]["revision"].clone();
            assert!(sheet(&list_then).is_string(), "{kind} has its own revision");
            assert_eq!(sheet(&list_then), sheet(&list_now), "{kind}'s didn't move with the list");
            assert!(still_as_read(&list_now, Some(kind), &sheet(&list_then)));
            assert!(still_as_read(&list_now, Some(kind), &list_then["revision"]), "{kind} from an app that sends the list's");
            assert!(still_as_read(&list_now, Some(kind), &json!("anything")), "{kind} isn't held to one at all");
            let first_step = list_now["emptyActions"][0]["menu"].as_array().unwrap().iter().find(|each| each["id"] == kind).unwrap();
            assert_eq!(first_step["form"]["revision"], sheet(&list_now), "{kind} as a first step is the same sheet");
        }
        let edit = |page: &Value, item: &Item| {
            let at = row(page, &format!("item-{}", item.id));
            (find_action(&at, "edit").unwrap()["form"]["revision"].clone(), at)
        };
        let (github_then, _) = edit(&opened, &github);
        let (_, github_now) = edit(&now, &github);
        assert!(!still_as_read(&github_now, Some("edit"), &github_then), "GitHub changed: its edit is refused");
        let (stripe_then, _) = edit(&opened, &stripe);
        let (_, stripe_now) = edit(&now, &stripe);
        assert!(still_as_read(&stripe_now, Some("edit"), &stripe_then), "Stripe didn't: its edit goes");
        // (A row's own change, a switch, is still held to the row's.)
        assert!(!still_as_read(&list_now, None, &list_then["revision"]));
        // Add… with a form of its own (an older app's Add Sign-in here) is held to that form's.
        let own = find_action(&list_now, "add").unwrap()["form"]["revision"].clone();
        assert!(still_as_read(&list_now, Some("add"), &own) && !still_as_read(&list_now, Some("add"), &list_then["revision"]));
    }

    /// New Agent… is filled in with the permission defaults as they are: one changed while its
    /// sheet was open (Run Commands now asks first) refuses it with the page as it is, never
    /// saving the old default as a rule of its own (#5844's review).
    #[test]
    fn an_add_whose_form_is_filled_with_defaults_is_held_to_them() {
        use super::super::kit::{find_action, find_row, group, page, still_as_read};
        let agents = |bash: &str| page("agents", "Agents", vec![group("agents", vec![json!({"id":"agents","title":"Agents","kind":"list","items":[],
            "add":{"id":"add","title":"New Agent…","form":{"title":"New Agent","submit":"Create Agent","fields":[
                {"id":"name","title":"Name","kind":"text","value":""},
                {"id":"may-bash","title":"Run commands","kind":"choice","value":bash,"choices":[{"id":"allow","title":"Allowed"},{"id":"ask","title":"Asks First"}]}]}}})])]);
        let (then, now) = (agents("allow"), agents("ask"));
        let was = find_action(find_row(&then, "agents").unwrap(), "add").unwrap()["form"]["revision"].clone();
        assert!(!still_as_read(find_row(&now, "agents").unwrap(), Some("add"), &was));
        assert!(still_as_read(find_row(&agents("allow"), "agents").unwrap(), Some("add"), &was));
    }

    /// Give… on a conversation's ask, or a bot's not listed, chooses nobody more and gives it to
    /// the one that asked; on a bot's, only where that bot is among those chosen.
    #[test]
    fn give_answers_the_one_that_asked_and_widens_nothing_for_it() {
        let known = facts(&[("bot_mira", "Mira")], json!([]));
        let from_conversation = ask_row(&json!({"id":"q_1","kind":"item","session":"ses_1","sessionTitle":"Release","need":"a key","wantKind":"api-key","wantName":"OPENAI_API_KEY"}), &known, true, "this Mac");
        let give = from_conversation["actions"].as_array().unwrap().iter().find(|a| a["id"] == "give").expect("Give…");
        let who = give["form"]["fields"].as_array().unwrap().iter().find(|f| f["id"] == "who").unwrap();
        assert_eq!(who["value"], "nobody");
        let unlisted = ask_row(&json!({"id":"q_2","kind":"item","bot":"bot_gone","botName":"Gone","need":"a key","wantKind":"api-key"}), &known, true, "this Mac");
        let give = unlisted["actions"].as_array().unwrap().iter().find(|a| a["id"] == "give").expect("Give…");
        assert_eq!(give["form"]["fields"].as_array().unwrap().iter().find(|f| f["id"] == "who").unwrap()["value"], "nobody");
        assert!(gives_to_asker(&json!({"session":"ses_1"}), &json!([])), "a conversation: given to it");
        assert!(gives_to_asker(&json!({"bot":"bot_mira"}), &Value::Null), "My Bots: Mira among them");
        assert!(gives_to_asker(&json!({"bot":"bot_mira"}), &json!([{"bot":"bot_mira"}])));
        assert!(!gives_to_asker(&json!({"bot":"bot_mira"}), &json!([{"bot":"bot_herald"}])), "others chosen: not given");
        assert!(!gives_to_asker(&json!({"bot":"bot_mira"}), &json!([])), "nobody chosen: not given");
    }

    #[test]
    fn a_day_is_today_yesterday_or_its_date() {
        let zone = jiff::tz::TimeZone::UTC;
        let now = jiff::Timestamp::from_second(1_796_644_800).unwrap().to_zoned(zone.clone());
        let at = |seconds: i64| jiff::Timestamp::from_second(seconds).unwrap().to_zoned(zone.clone());
        assert_eq!(day_words(at(1_796_644_000), &now), "today");
        assert_eq!(day_words(at(1_796_644_800 - 86_400), &now), "yesterday");
        assert_eq!(day_words(at(1_796_644_800 - 9 * 86_400), &now), "Nov 28");
        assert_eq!(day_words(at(1_764_000_000), &now), "Nov 24, 2025");
    }
}
