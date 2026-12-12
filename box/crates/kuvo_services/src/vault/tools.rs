use std::sync::Arc;

use kuvo_protocol::routes::{get_kuvo_vault_tools as list, post_kuvo_vault_tools as call};
use kuvo_server::{Access, Registry};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{
    Error, How, Item, Kind, Result,
    activity::{Action, Entry},
    asks::{AskKind, Decision},
    broker::Where,
    fill::{NOT_CALLING, text},
    helper::millis,
    identity::Identity,
    items::one_line,
    routes::{Resident, body, typed},
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Answer {
    pub text: String,
    pub is_error: bool,
}

impl Answer {
    pub fn spoken(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: false,
        }
    }

    pub fn failure(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
        }
    }
}

#[derive(Clone)]
pub(crate) struct VaultToolOrigin {
    pub session: String,
    pub session_bound: bool,
}

/// The kinds of item an agent may name when it asks for one.
const ASKED_KINDS: [&str; 5] = ["api-key", "sign-in", "ssh-key", "file", "note"];
pub(super) const NOT_FOR_AGENTS: &str = "That item is an integration's own sign-in: it isn't given to agents.";

/// An SSH key: Kuvo's SSH agent signs with it, and it's never handed to a command.
pub(super) fn ssh(item: &Item) -> bool {
    item.kind == Kind::Key && (item.ssh_public_key.is_some() || item.fields.iter().any(|field| field == "private_key"))
}

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    routes.register::<list::Spec, _, _>(Access::Any, move |_| {
        async move {
            typed::<_, 200>(json!({"tools": definitions()}))
        }
    });
    let resident = resident.clone();
    routes.register::<call::Spec, _, _>(Access::Any, move |call| {
        let resident = resident.clone();
        async move {
            let given = body(&call.request);
            let name = text(&given, "name").unwrap_or_default();
            let bound = call.extension::<VaultToolOrigin>().is_some_and(|origin| origin.session_bound && Some(origin.session.as_str()) == text(&given, "session"));
            let answer = if name != "vault_items" {
                if let Some(operation) = operation(&call.request, &given)? {
                    let asked_at = given.clone();
                    let method = name.to_owned();
                    let cancel = if name == "vault_run" {
                        CancellationToken::new()
                    } else {
                        call.cancel.clone()
                    };
                    let runner = resident.clone();
                    resident
                        .broker
                        .ledger
                        .answer(&call.request.path, &given, operation, async move {
                            runner
                                .call_tool(&method, &asked_at, bound, &cancel)
                                .await
                                .unwrap_or_else(|error| Answer::failure(error.message))
                        })
                        .await?
                } else {
                    run(&resident, name, &given, bound, &call.cancel).await
                }
            } else {
                run(&resident, name, &given, bound, &call.cancel).await
            };
            typed::<_, 200>(answer)
        }
    });
}

async fn run(
    resident: &Arc<Resident>,
    name: &str,
    given: &Map<String, Value>,
    bound: bool,
    cancel: &CancellationToken,
) -> Answer {
    resident
        .call_tool(name, given, bound, cancel)
        .await
        .unwrap_or_else(|error| Answer::failure(error.message))
}

fn operation<'a>(
    request: &'a kuvo_server::DispatchRequest,
    given: &'a Map<String, Value>,
) -> Result<Option<&'a str>> {
    let header = request
        .headers
        .get("x-kuvo-operation")
        .map(|header| header.to_str().unwrap_or_default());
    let field = given
        .get("operation")
        .map(|field| field.as_str().unwrap_or_default());
    if header
        .zip(field)
        .is_some_and(|(header, field)| header != field)
    {
        return Err(Error::refused(400, "Invalid tool operation id."));
    }
    let id = header.or(field);
    if id.is_some_and(|id| !valid_operation(id)) {
        return Err(Error::refused(400, "Invalid tool operation id."));
    }
    Ok(id)
}

fn valid_operation(id: &str) -> bool {
    (1..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Resident {
    async fn call_tool(
        self: &Arc<Self>,
        name: &str,
        given: &Map<String, Value>,
        bound: bool,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        let args = given
            .get("arguments")
            .filter(|value| value.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let session = text(given, "session").unwrap_or_default();
        let proved = self.broker.reader.calling(session, &[name], Some(&args)).await.is_some();
        // A native agent's own connection (`bound`) is its conversation's, and some show their
        // tool call only once it has returned: every agent's call is proved one of these ways.
        if name.is_empty() || (!proved && !(bound && self.broker.reader.native_running(session).await)) {
            return Ok(Answer::failure(NOT_CALLING));
        }
        let caller = self.broker.reader.caller(session).await;
        let Value::Object(args) = args else {
            unreachable!("tool args are an object")
        };
        match name {
            "vault_items" => self.list_tool(&caller).await,
            "vault_ask" => self.ask_for_item(&caller, &args, cancel).await,
            "vault_run" => self.run_tool(&caller, &args, cancel).await,
            "vault_withdraw" => {
                let Some(id) = text(&args, "id") else { return Ok(Answer::failure("Name the request to withdraw.")); };
                let owns = self.broker.asks.list().iter().any(|ask| ask.id == id
                    && ask.session.as_deref() == Some(&caller.root)
                    && ask.bot.as_deref() == caller.bot.as_ref().map(|bot| bot.id.as_str()));
                if owns && self.broker.asks.cancel_for(&caller.root, id) {
                    Ok(Answer::spoken("Request withdrawn."))
                } else {
                    // (Not said of one that may be among those that couldn't be read.)
                    Ok(Answer::failure(self.broker.asks.unreadable().unwrap_or("That request isn't waiting in your conversation.")))
                }
            },
            _ => Ok(Answer::failure(format!(
                "There's no vault tool “{}”.",
                one_line(name, 40)
            ))),
        }
    }

    async fn list_tool(&self, caller: &Identity) -> Result<Answer> {
        let caller = caller.clone();
        let pending = self.broker.asks.list().into_iter().filter(|ask| ask.session.as_deref() == Some(&caller.root)
            && ask.bot.as_deref() == caller.bot.as_ref().map(|bot| bot.id.as_str()))
            .map(|ask| format!("{}: {}", ask.id, super::session_asks::title(&ask))).collect::<Vec<_>>();
        let mut answer = match self.list_available(&caller).await {
            Ok(answer) => answer,
            Err(error) if !pending.is_empty() => Answer::failure(error.message),
            Err(error) => return Err(error),
        };
        if !pending.is_empty() {
            answer.text += &format!("\nYour open requests (use vault_withdraw to take one back):\n{}", pending.join("\n"));
        }
        if caller.bot.is_some() && let Some(why) = self.broker.asks.unreadable() {
            answer.text += &format!("\n{why} Ones you made before may still be waiting.");
        }
        Ok(answer)
    }

    async fn list_available(&self, caller: &Identity) -> Result<Answer> {
        let caller = caller.clone();
        self.on_lane(move |resident| {
            // (Items another computer keeps are in the setup's list, not this vault.)
            let listed = resident.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten().map(|catalogue| catalogue.items).unwrap_or_default();
            resident.with(|local| {
                let items: Vec<_> = local.vault.items()?.into_iter().filter(Item::for_agents).collect();
                let elsewhere: Vec<_> = listed.into_iter().filter(|item| item.for_agents() && !items.iter().any(|here| here.id == item.id)).collect();
                if let Some(why) = local.vault.paused_for(caller.bot.as_ref().map(|bot| bot.id.as_str()), Some(&caller.root))? { return Ok(Answer::spoken(why)); }
                let grants = local.vault.grants()?;
                let mut usable = 0;
                let mut lines = Vec::new();
                for item in &items {
                    if local.vault.item_paused(&item.id)?.is_some() { continue; }
                    let ssh = ssh(item);
                    let shared = Identity { holder: Some("shared".into()), ambiguous: true, ..Identity::default() };
                    let Some(how) = caller.grant(item, &grants, false).or_else(|| ssh.then(|| shared.grant(item, &grants, false)).flatten().filter(|how| *how == How::Own)) else { continue };
                    usable += 1;
                    if ssh && caller.ssh_shared && shared.grant(item, &grants, false) != Some(How::Own) {
                        lines.push(format!("- “{}”: {}", item.name, Identity::ambiguous_ssh_reason(item, &grants)));
                        continue;
                    }
                    let grant = if ssh && !cfg!(unix) { "SSH-agent use is not available on native Windows yet" } else if how == How::Own { "yours to use" } else { "the user is asked each time" };
                    lines.push(format!("- “{}”: {}; {grant}.", item.name, described(item)));
                    if item.kind == Kind::Note && item.readable == Some(true) && how == How::Own
                        && let Ok(values) = local.vault.values(&item.id)
                        && let Some(text) = values.get("text").filter(|text| !text.expose().is_empty())
                    {
                        lines.push(format!("  It reads: {}", cut(text.expose(), 4000)));
                    }
                }
                let mut away = 0;
                for item in &elsewhere {
                    if caller.grant(item, &grants, false).is_none() { continue; }
                    away += 1;
                    let kept = resident.kept_elsewhere(&item.id).map_or_else(|| "isn't on this computer yet".into(), |computer| format!("is kept only on {computer}"));
                    lines.push(format!("- “{}”: {}; it {kept}, so it can't be used here.", item.name, kind_words(item)));
                }
                let more = match items.len() + elsewhere.len() - usable - away {
                    0 => String::new(),
                    1 => "The vault has one more item you may not use. If you need one, ask with vault_ask.".into(),
                    count => format!("The vault has {count} more items you may not use. If you need one, ask with vault_ask."),
                };
                if lines.is_empty() {
                    let rest = if more.is_empty() { "If you need a sign-in, a key, a file or a note, ask with vault_ask." } else { &more };
                    return Ok(Answer::spoken(format!("You may use nothing in the vault yet. {rest}")));
                }
                let more = if more.is_empty() { more } else { format!("\n\n{more}") };
                Ok(Answer::spoken(format!(
                    "What you may use, by name:\n{}{more}\n\n{USE}",
                    lines.join("\n")
                )))
            })
        }).await
    }

    async fn ask_for_item(
        self: &Arc<Self>,
        caller: &Identity,
        args: &Map<String, Value>,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        let need = one_line(text(args, "need").unwrap_or_default(), 200);
        let why = one_line(text(args, "why").unwrap_or_default(), 300);
        let (need, why) = (need.trim(), why.trim());
        if need.is_empty() || why.is_empty() {
            return Ok(Answer::failure("Say what you need and why."));
        }
        let site = text(args, "site").and_then(super::site_of);
        let place = Where {
            site: site.clone(),
            program: None,
            why: Some(format!("{need}: {why}")),
        };
        let asker = caller.clone();
        self.block(move |local| local.note_agent(Action::Asked, None, &asker, &place, None, None)).await?;
        let mut question = self.broker.question(AskKind::Item, caller).await;
        question.need = Some(need.into());
        question.want_kind = text(args, "kind").filter(|kind| ASKED_KINDS.contains(kind)).map(str::to_owned);
        question.want_name = text(args, "name").map(|name| one_line(name, 120).trim().to_owned()).filter(|name| !name.is_empty());
        question.why = Some(why.into());
        question.site = site;
        let given = self.broker.wait(question, cancel).await?;
        let (answer, once) = self.give_item(caller, given).await?;
        if let Some(item) = once { self.broker.allow_once(caller, &item); }
        Ok(answer)
    }

    pub(super) async fn give_item(
        self: &Arc<Self>, caller: &Identity, mut given: super::asks::Answer,
    ) -> Result<(Answer, Option<String>)> {
        let chosen = given.item.clone();
        let item = self.block(move |local| chosen.as_deref().map(|id| local.vault.item(id)).transpose().map(Option::flatten)).await?;
        let Some(item) = item.filter(|item| given.decision != Decision::No && item.for_agents()) else {
            given.acknowledge()?;
            return Ok((Answer::spoken("The user didn't give you anything for this. Go on without it, or say what's missing in your report."), None));
        };
        let who = (given.decision == Decision::Always).then(|| caller.always_for(&self.broker.account)).flatten();
        let once = who.is_none();
        if let Some(who) = who {
            let now = millis();
            let entry = Entry::agent(Action::Granted, Some(&item), caller,
                &Where::default(), Some("own"), given.by.as_deref(), now)?;
            self.keep_grant(&item.id, who, Some(How::Own), now, vec![entry]).await?;
        } else {
            let (allowed, asker, by) = (item.clone(), caller.clone(), given.by.clone());
            self.block(move |local| local.note_agent(Action::Allowed, Some(&allowed), &asker,
                &Where::default(), Some("once"), by.as_deref())).await?;
        }
        given.acknowledge()?;
        Ok((Answer::spoken(gave_item(&item, once)), once.then(|| item.id.clone())))
    }
}

/// How agents use what the vault lets them, said once under `vault_items`'s list.
const USE: &str = "Use an item by its name: browser_sign_in fills a sign-in on its own site, Git and SSH use Kuvo's SSH agent on macOS and Linux, and vault_run puts an API key, a file or a note in one command's environment. A key, file, note or password you may use in a command, you can read, so keep values out of what you write: Kuvo hides them in vault_run's output only so they don't land in the conversation by accident.";

fn gave_item(item: &Item, once: bool) -> String {
    let once = if once { ", for this once" } else { "" };
    let how = if item.only_for_signing_in() {
        "browser_sign_in"
    } else if item.kind == Kind::Login {
        "browser_sign_in, or vault_run for its password"
    } else if ssh(item) {
        if cfg!(unix) { "SSH or Git through Kuvo's SSH agent" } else { "SSH-agent use is not available on native Windows yet" }
    } else {
        "vault_run"
    };
    format!("The user gave you “{}” ({}){once}. Use it by that name with {how}.", item.name, described(item))
}

/// A word or two for its kind: "a sign-in", "an SSH key", "an API key", "a file", "a note".
fn kind_words(item: &Item) -> &'static str {
    match item.kind {
        Kind::Login => "a sign-in",
        Kind::Key if ssh(item) => "an SSH key",
        Kind::Key => "an API key",
        Kind::File => "a file",
        Kind::Note => "a note",
    }
}

/// Its kind and what an agent needs to use it: sites, username, fields, a file's name and size.
fn described(item: &Item) -> String {
    let mut words = kind_words(item).to_owned();
    if !item.sites.is_empty() {
        words += &format!(" for {}", item.sites.join(", "));
    }
    match item.kind {
        Kind::Login => {
            if let Some(name) = item.username.as_ref().filter(|name| !name.is_empty()) {
                words += &format!(", username {name}");
            }
            words += if item.only_for_signing_in() { ", only for signing in with browser_sign_in" } else { ", for browser_sign_in or its password in vault_run" };
        }
        Kind::Key if ssh(item) => {}
        Kind::Key if item.fields.len() > 1 => words += &format!(" (fields: {}; name one as `{}.<field>`)", item.fields.join(", "), item.name),
        Kind::File => {
            let size = item.file_size.map(|size| format!(", {}", super::size_words(size))).unwrap_or_default();
            if let Some(name) = &item.file_name {
                words += &format!(", {name}{size}");
            } else {
                words += &size;
            }
            words += ": its variable gets the path of a private copy";
        }
        Kind::Key | Kind::Note => {}
    }
    words
}

fn cut(text: &str, maximum: usize) -> String {
    if text.encode_utf16().count() <= maximum {
        return text.into();
    }
    let mut units = 0;
    let mut cut: String = text
        .chars()
        .take_while(|char| {
            units += char.len_utf16();
            units < maximum
        })
        .collect();
    cut.push('…');
    cut
}

fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "vault_items", "title": "List vault items",
            "description": "List the sign-ins, SSH keys, API keys, files and notes you may use, how to use each, and whether the user is asked first; it also says why SSH refused a key.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "vault_ask", "title": "Ask for a vault item",
            "description": "Ask the user for something vault_items doesn't list: a sign-in, an SSH key, an API key, a file or a note. They pick one or say no; you get its name. If the turn stops waiting, the request stays open and you get the answer in a later turn. Withdraw it with vault_withdraw if you no longer need it.",
            "inputSchema": { "type": "object", "properties": {
              "need": { "type": "string", "description": "What you need, in a few words, like “a sign-in for play.google.com” or “an OpenAI API key”." },
              "why": { "type": "string", "description": "Why you need it, in one sentence the user reads." },
              "site": { "type": "string", "description": "The site or host it's for, if any." },
              "kind": { "type": "string", "enum": ASKED_KINDS, "description": "What kind of item it is, if you know: an API key, a website sign-in, an SSH key, a file or a note." },
              "name": { "type": "string", "description": "The name to save it under, if you know one, like OPENAI_API_KEY." }
            }, "required": ["need", "why"], "additionalProperties": false }
        }),
        json!({
            "name": "vault_withdraw", "title": "Withdraw a vault request",
            "description": "Take back a still-open vault request from your conversation, if you no longer need it. The request id is in the waiting result.",
            "inputSchema": { "type": "object", "properties": {
                "id": { "type": "string", "description": "The request id." }
            }, "required": ["id"], "additionalProperties": false }
        }),
        json!({
            "name": "vault_run", "title": "Run with vault items",
            "description": "Run one command in the user's shell (Git Bash on Windows) in your project's folder with vault items in its environment, never on its command line. In `variables`, each variable gets an item by name (or `Item.field`): an API key's or note's text, or for a file the path of a private copy with the file's own name, removed when the command ends. In `files`, a key's or note's text comes as a file (`<variable>.txt`) instead. The command can read these values; Kuvo hides them in its output so they don't land in the conversation by accident, so don't print them. The user may be asked first.",
            "inputSchema": { "type": "object", "properties": {
              "command": { "type": "string", "description": "Shell source, using the variables (`curl -H \"Authorization: Bearer $OPENAI_API_KEY\" …`)." },
              "variables": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Each variable, and the item (or `Item.field`) it gets." },
              "files": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Each variable that gets the path of a file holding a key's or note's text, and its item." },
              "why": { "type": "string", "description": "Why you need these, in one sentence the user reads." },
              "timeout": { "type": "number", "description": "In seconds: 300 by default, 600 at most." }
            }, "required": ["command", "why"], "additionalProperties": false }
        }),
    ]
}
