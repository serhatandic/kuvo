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
    broker::{UNCHECKED, Where},
    fill::{NOT_CALLING, text},
    helper::millis,
    identity::Identity,
    items::one_line,
    mask,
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
        let author = if bound && name != "vault_items" {
            self.broker.reader.ask_author(session, name, &args).await
        } else {
            None
        };
        if bound && name == "vault_withdraw" && author.is_none() {
            return Ok(Answer::failure("Kuvo couldn't verify which agent is asking."));
        }
        let session = author.as_deref().unwrap_or(session);
        let proved = author.is_some() || self.broker.reader.calling(session, &[name], Some(&args)).await.is_some();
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
            "vault_ask" | "vault_ask_to_save" => self.ask_for_item(&caller, &args, name == "vault_ask_to_save", cancel).await,
            "vault_run" => match self.run_tool(&caller, &args, cancel).await {
                // (It asked, and its agent goes on: nothing went wrong.)
                Err(open) if super::asks::asked_and_open(&open.message) => Ok(Answer::spoken(open.message)),
                ran => ran,
            },
            "vault_withdraw" => {
                let Some(id) = text(&args, "id") else { return Ok(Answer::failure("Name the request to withdraw.")); };
                let owns = self.broker.asks.list().iter().any(|ask| ask.id == id
                    && ask.session.as_deref() == Some(&caller.root)
                    && ask.bot.as_deref() == caller.bot.as_ref().map(|bot| bot.id.as_str()));
                if owns && self.cancel_session_ask(&caller.session, id) {
                    if let Err(why) = self.broker.reader.taken_back(&caller.root, id).await {
                        return Ok(Answer::failure(why));
                    }
                    Ok(Answer::spoken("Request withdrawn."))
                } else {
                    // (Not said of one that may be among those that couldn't be read.)
                    Ok(Answer::failure(self.broker.asks.unreadable().unwrap_or("That request isn't waiting in your conversation. A Vault answer may still be taking effect.")))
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
        let pending = self.broker.asks.list().into_iter().filter(|ask| ask.asked_by(&caller.session) && ask.session.as_deref() == Some(&caller.root)
            && ask.bot.as_deref() == caller.bot.as_ref().map(|bot| bot.id.as_str()))
            .map(|ask| format!("{}: {}", ask.id, super::session_asks::plain(&ask))).collect::<Vec<_>>();
        let mut answer = match self.list_available(&caller).await {
            Ok(answer) => answer,
            Err(error) if !pending.is_empty() => Answer::failure(error.message),
            Err(error) => return Err(error),
        };
        if !pending.is_empty() {
            answer.text += &format!("\nYour open requests (use my_asks to take one back):\n{}", pending.join("\n"));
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
            let listed = resident.fleet.get().map(|fleet| fleet.catalogue()).transpose()?.flatten().unwrap_or_default();
            resident.with(|local| {
                let items: Vec<_> = local.vault.items()?.into_iter().filter(Item::for_agents).collect();
                let here: std::collections::HashSet<&str> = items.iter().map(|item| item.id.as_str()).collect();
                let elsewhere: Vec<_> = listed.items.iter().filter(|item| item.for_agents() && !here.contains(item.id.as_str())).collect();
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
                    let grant = if how == How::Own { "yours to use" } else { "the user is asked each time" };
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
        save: bool,
        cancel: &CancellationToken,
    ) -> Result<Answer> {
        let (need, why) = (text(args, "need").unwrap_or_default(), text(args, "why").unwrap_or_default());
        if need.trim().is_empty() || why.trim().is_empty() {
            return Ok(Answer::failure("Say what you need and why."));
        }
        // (Hidden first, then trimmed and cut to length: a value cut short would no longer be found.)
        let name = text(args, "name").unwrap_or_default();
        if save && (name.trim().is_empty() || !text(args, "kind").is_some_and(|kind| ASKED_KINDS.contains(&kind))
            || args.keys().any(|k| !matches!(k.as_str(), "need" | "why" | "name" | "kind" | "site"))) {
            return Ok(Answer::failure("Say what to save, its kind, the name to save it under and why, and nothing else. Never send the value."));
        }
        if save && caller.root.is_empty() {
            return Ok(Answer::failure("Ask from a conversation: the answer comes there."));
        }
        let site = text(args, "site").unwrap_or_default();
        let host = super::site_of(site).filter(|host| host.len() <= 253).unwrap_or_default();
        // The suggestion and site are kept in the same journal as the reason.
        // Check the original site too, before URL parsing can change a value.
        let heard = self.hear(caller, [need.to_owned(), why.to_owned(), name.to_owned(), site.to_owned(), host.clone()]).await?;
        let (need, why, want_name, site) = match heard.shown {
            Some([need, why, shown_name, shown_site, shown_host]) => (
                Some(one_line(&need, 200).trim().to_owned()),
                one_line(&why, 300).trim().to_owned(),
                (shown_name == mask::squeezed(name)).then(|| one_line(name, 120).trim().to_owned()).filter(|name| !name.is_empty()),
                (shown_site == mask::squeezed(site) && shown_host == mask::squeezed(&host) && !host.is_empty()).then_some(host),
            ),
            None => (None, UNCHECKED.to_owned(), None, None),
        };
        let place = Where {
            site: site.clone(),
            program: None,
            why: Some(need.as_ref().map_or_else(|| why.clone(), |need| format!("{need}: {why}"))),
            words: None,
        };
        let asker = caller.clone();
        self.block(move |local| local.note_agent(Action::Asked, None, &asker, &place, None, None)).await?;
        let mut question = self.broker.question(if save { AskKind::Save } else { AskKind::Item }, caller).await;
        question.always &= !save;
        question.need = need;
        question.want_kind = text(args, "kind").filter(|kind| ASKED_KINDS.contains(kind)).map(str::to_owned);
        question.want_name = want_name;
        question.why = Some(why);
        question.words = Some(heard.mark);
        question.site = site;
        if question.durable() {
            let id = self.broker.asks.post_item(question, cancel)?;
            return Ok(Answer::spoken(super::asks::go_on(&id)));
        }
        // (Asked outside any conversation: there's nowhere for a later answer to go.)
        let given = self.broker.wait(question, cancel).await?;
        let (answer, once, _) = self.give_item(caller, given).await?;
        if let Some(item) = once { self.broker.allow_once(caller, &item); }
        Ok(answer)
    }

    /// What the agent is told, the item where it's for this once, and the name of what was given.
    pub(super) async fn give_item(
        self: &Arc<Self>, caller: &Identity, mut given: super::asks::Answer,
    ) -> Result<(Answer, Option<Item>, Option<String>)> {
        let chosen = given.item.clone();
        let item = self.block(move |local| chosen.as_deref().map(|id| local.vault.item(id)).transpose().map(Option::flatten)).await?;
        if let Some(version) = &given.saved
            && item.as_ref().is_none_or(|item| &item.version() != version)
        {
            return Err(Error::refused(409, "The saved item changed. Ask again."));
        }
        let Some(item) = item.filter(|item| given.decision != Decision::No && item.for_agents()) else {
            given.acknowledge()?;
            return Ok((Answer::spoken("The user didn't give you anything for this. Go on without it, or say what's missing in your report."), None, None));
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
        let name = item.name.clone();
        Ok((Answer::spoken(gave_item(&item, once)), once.then_some(item), Some(name)))
    }
}

/// How agents use what the vault lets them, said once under `vault_items`'s list.
const USE: &str = "Use an item by its name: browser_sign_in fills a sign-in on its own site, Git and SSH use Kuvo's SSH agent, and vault_run puts an API key, a file or a note in one command's environment. A key, file, note or password you may use in a command, you can read, so keep values out of what you write: Kuvo hides them in vault_run's output only so they don't land in the conversation by accident.";

fn gave_item(item: &Item, once: bool) -> String {
    let once = if once { ", for this once" } else { "" };
    let how = if item.only_for_signing_in() {
        "browser_sign_in"
    } else if item.kind == Kind::Login {
        "browser_sign_in, or vault_run for its password"
    } else if ssh(item) {
        "SSH or Git through Kuvo's SSH agent"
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

pub(crate) fn definitions() -> Vec<Value> {
    vec![
        json!({
            "name": "vault_items", "title": "List vault items",
            "description": "List the sign-ins, SSH keys, API keys, files and notes you may use, how to use each, and whether the user is asked first; it also says why SSH refused a key.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        }),
        json!({
            "name": "vault_ask", "title": "Ask for a vault item",
            "description": "Ask for a sign-in, SSH key, API key, file or note. Kuvo checks the Vault automatically for a matching name or site and kind. The user can give an existing item, add one or decline. This returns at once: go on with other work, and the answer comes to your conversation as a message. Withdraw it with my_asks.",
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
            "description": "Run one command in the user's shell (Git Bash on Windows) in your project's folder with vault items in its environment, never on its command line. In `variables`, each variable gets an item by name (or `Item.field`): an API key's or note's text, or for a file the path of a private copy with the file's own name, removed when the command ends. In `files`, a key's or note's text comes as a file (`<variable>.txt`) instead. The command can read these values; Kuvo hides them in its output so they don't land in the conversation by accident, so don't print them. The user may be asked first. If they don't answer within a minute, this returns without running the command: go on with other work, and their answer comes to your conversation as a message.",
            "inputSchema": { "type": "object", "properties": {
              "command": { "type": "string", "description": "Shell source, using the variables (`curl -H \"Authorization: Bearer $OPENAI_API_KEY\" …`)." },
              "variables": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Each variable, and the item (or `Item.field`) it gets." },
              "files": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Each variable that gets the path of a file holding a key's or note's text, and its item." },
              "why": { "type": "string", "description": "Why you need these, in one sentence the user reads." },
              "timeout": { "type": "number", "description": "In seconds: 300 by default, 600 at most." }
            }, "required": ["command", "why"], "additionalProperties": false }
        }),
        // (A tool of its own, not a flag on vault_ask: an older box would ignore the flag and ask
        // for access.)
        json!({
            "name": "vault_ask_to_save", "title": "Ask to save something in the Vault",
            "description": "Ask the user to save a sign-in, SSH key, API key, file or note in their Vault, without you getting to use it: for later, or for someone else. They enter it on a card, and you never see it. This returns at once: go on with other work, and a message tells you the name it was saved under, or that they chose not to. If you need to use an item yourself, use vault_ask. Withdraw it with my_asks.",
            "inputSchema": { "type": "object", "properties": {
              "need": { "type": "string", "description": "What to save, in a few words, like “the staging server's API key”. Never the value." },
              "kind": { "type": "string", "enum": ASKED_KINDS, "description": "What kind of item it is." },
              "name": { "type": "string", "description": "The name to save it under, like STAGING_API_KEY. The user can change it." },
              "why": { "type": "string", "description": "What it's for, in one sentence the user reads." },
              "site": { "type": "string", "description": "The site or host it's for, if any." }
            }, "required": ["need", "kind", "name", "why"], "additionalProperties": false }
        }),
    ]
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::super::{
        How, Who, asks,
        broker::Allowed,
        identity::Bot,
        pool_load_tests::{Line, SESSION},
        session_asks::VaultWaiting,
        store::Choice,
    };
    use super::*;

    // (Made-up values: nothing here is a real password or token.)
    const PASSWORD: &str = "plumtart";
    const OTHER: &str = "pearcake";
    const TOKEN: &str = "fixture_tok_4f9a1c77e0b25d83";
    const ASKS_FIRST: [Choice; 1] = [Choice { who: Who::Bots { bots: true }, how: How::Ask }];

    /// The box's vault in a folder of its own, with Scout's conversation there.
    fn resident(root: &Path) -> Arc<Resident> {
        let (home, account) = (root.join("home"), root.join("account"));
        let bot = home.join("bots/bot_scout");
        for folder in [&account, &bot, &home.join("agents/sessions")] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(bot.join("bot.json"), r#"{"kuvo":1,"id":"bot_scout","name":"Scout"}"#).unwrap();
        std::fs::write(bot.join("session"), SESSION).unwrap();
        let resident = Resident::new_fixture(&home, account.clone(), &account, None);
        let engine = kuvo_engine::Engine::new(home, Default::default()).unwrap().with_agent_sessions(Arc::new(Line::default()));
        resident.broker.reader.attach_engine(engine);
        resident
    }

    fn scout() -> Identity {
        Identity {
            session: SESSION.into(),
            root: SESSION.into(),
            bot: Some(Bot { id: "bot_scout".into(), name: "Scout".into(), session: SESSION.into() }),
            ..Identity::default()
        }
    }

    /// Adds an item as the person does: for My Bots, unless `who` says otherwise.
    fn add(resident: &Resident, given: Value, who: Option<&[Choice]>) -> Item {
        resident.with(|local| local.vault.add_for(given.as_object().unwrap().clone(), 1, Some("fixture".into()), who)).unwrap()
    }

    async fn call(resident: &Arc<Resident>, tool: &str, args: &Value, cancel: &CancellationToken) -> Result<Answer> {
        let args = args.as_object().unwrap();
        match tool {
            "vault_run" => resident.run_tool(&scout(), args, cancel).await,
            _ => resident.ask_for_item(&scout(), args, tool == "vault_ask_to_save", cancel).await,
        }
    }

    /// A request as it waits: what's on it, what the bell and notices get of it, and everything
    /// written to disk or sent to clients about it.
    struct Asked {
        need: Option<String>,
        why: Option<String>,
        notice: VaultWaiting,
        everywhere: String,
    }

    /// Calls `tool` as Scout, reads its request while it waits, then answers it.
    async fn ask(root: &Path, resident: &Arc<Resident>, tool: &'static str, args: Value, answer: asks::Answer) -> (Asked, Answer) {
        let mut waiting = resident.session_waiting();
        let cancel = CancellationToken::new();
        let mut asking = std::pin::pin!(call(resident, tool, &args, &cancel));
        let posted = matches!(tool, "vault_ask" | "vault_ask_to_save");
        if posted {
            assert!(!asking.as_mut().await.unwrap().is_error);
        } else {
            tokio::select! {
                changed = waiting.changed() => changed.unwrap(),
                _ = &mut asking => panic!("{tool} ended without asking"),
            }
        }
        let notice = waiting.borrow_and_update()[0].clone();
        let question = resident.broker.asks.list().remove(0);
        let read = |file: &str| std::fs::read_to_string(root.join("home").join(file)).unwrap();
        let everywhere = [
            read("run/vault-asks.json"),
            read("box/vault/activity.jsonl").lines().last().unwrap().to_owned(),
            serde_json::to_string(&question).unwrap(),
            notice.title.clone(),
            notice.why.clone().unwrap_or_default(),
        ].join("\n");
        let answered = if posted {
            Answer::spoken(late(resident, &question.id, answer).await)
        } else {
            assert!(resident.broker.asks.reply(&question.id, Some(SESSION), answer).is_ok());
            asking.await.unwrap()
        };
        (Asked { need: question.need, why: question.why, notice, everywhere }, answered)
    }

    /// Calls `tool` as Scout and stops waiting once its request is out: the request's id, and what
    /// the call was told, without that id.
    async fn leave(resident: &Arc<Resident>, tool: &str, args: Value) -> (String, String) {
        if matches!(tool, "vault_ask" | "vault_ask_to_save") {
            let told = call(resident, tool, &args, &CancellationToken::new()).await.unwrap().text;
            let id = resident.session_waiting().borrow().iter().find(|row| told.contains(&row.id)).unwrap().id.clone();
            return (id.clone(), told.replace(&id, "<id>"));
        }
        let (mut waiting, cancel) = (resident.session_waiting(), CancellationToken::new());
        let (told, ()) = tokio::join!(call(resident, tool, &args, &cancel), async {
            waiting.changed().await.unwrap();
            cancel.cancel();
        });
        let Err(told) = told else { panic!("{tool} was answered") };
        let id = told.message.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').find(|word| word.starts_with("q_")).expect("its id").to_owned();
        let told = told.message.replace(&id, "<id>");
        (id, told)
    }

    /// The person answers request `id` after its call stopped waiting: what its conversation is
    /// told, without the id.
    async fn late(resident: &Arc<Resident>, id: &str, answer: asks::Answer) -> String {
        let book = &resident.broker.asks;
        let Ok(reply) = book.reply(id, Some(SESSION), answer) else { panic!("{id} isn't waiting") };
        resident.finish_reply(reply).await.unwrap();
        let told = book.deliveries().into_iter().find(|(ask, _)| ask.id == id).expect("the late answer").1;
        book.remove(id, None).unwrap();
        told.replace(id, "<id>")
    }

    #[tokio::test(start_paused = true)]
    async fn a_bot_can_keep_working_until_its_vault_request_is_answered() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        let args = json!({"need":"a key","why":"Check limits"});
        let cancel = CancellationToken::new();
        let posted = call(&resident, "vault_ask", &args, &cancel).await.unwrap();
        let id = resident.session_waiting().borrow()[0].id.clone();
        assert!(!posted.is_error && posted.text.contains(&id));
        let again = call(&resident, "vault_ask", &args, &cancel).await.unwrap();
        assert_eq!(again.text, posted.text);
        assert_eq!(resident.session_waiting().borrow().len(), 1);
        let book = &resident.broker.asks;
        let question = book.list().remove(0);
        assert_eq!(book.landed(&question)["words"], "Answered.", "nothing more is known after a restart");
        let Ok(reply) = book.reply(&id, Some(SESSION), asks::Answer::default()) else { panic!("it isn't waiting") };
        resident.finish_reply(reply).await.unwrap();
        assert_eq!(book.landed(&question)["words"], "Not given.");
        book.remove(&id, None).unwrap();
        assert!(resident.session_waiting().borrow().is_empty());
    }

    #[tokio::test]
    async fn a_vault_request_suggests_a_name_or_one_matching_site_and_kind_without_granting_access() {
        use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let key = |name: &str| add(&resident, json!({
            "kind":"key", "name":name, "sites":["billing.test"], "values":{"value":TOKEN}
        }), Some(&[]));
        let staging = key("Staging");
        let request = DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/sessions/{SESSION}/asks"),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let mut args = json!({"need":"a key","kind":"api-key","site":"billing.test","why":"Check limits"});
        let (id, _) = leave(&resident, "vault_ask", args.clone()).await;
        let shown = || async {
            resident.session_asks(&[SESSION.into()], &request).await.ok().unwrap().remove(0).card
        };
        assert_eq!(shown().await.suggested_item.as_ref(), Some(&staging.id));
        let live = key("Live");
        assert_eq!(shown().await.suggested_item, None);
        assert!(resident.cancel_session_ask(SESSION, &id));
        args["name"] = json!(live.name);
        leave(&resident, "vault_ask", args).await;
        let card = shown().await;
        assert_eq!(card.suggested_item, Some(live.id));
        assert!(card.suggested_title.unwrap().contains(&live.name));
        assert_eq!(card.choices.iter().filter(|choice| choice.item.is_some()).count(), 4);
        assert!(!resident.broker.has_once(&scout(), &staging, false));
    }

    #[tokio::test]
    async fn marketplace_vault_header_is_hidden_from_agent_and_bot_tools() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let item = add(&resident, json!({
            "kind":"key", "name":"Fixture integration", "sites":["fixture.example.test"],
            "integrationApproval":"a".repeat(64), "values":{"value":TOKEN}
        }), Some(&[]));
        for caller in [scout(), Identity { bot: None, ..scout() }] {
            let list = resident.list_tool(&caller).await.unwrap();
            assert!(!list.text.contains(&item.name) && !list.text.contains(TOKEN));
            for name in [item.id.clone(), format!("{}.value", item.name)] {
                let args = json!({"command":"true","why":"fixture","variables":{"KEY":name}});
                let result = resident.run_tool(&caller, args.as_object().unwrap(), &CancellationToken::new()).await;
                assert_eq!(result.err().map(|e| e.status), Some(404));
            }
        }
    }

    /// A bot that puts a value it may use into its request: shown as dots, a plain short password
    /// as much as a token, before the request is kept, shown or noticed.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_never_shows_a_value_its_bot_may_use() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        add(&resident, json!({"kind":"login","name":"Fixture site","sites":["fixture.example.test"],"signInOnly":false,"values":{"password":PASSWORD}}), None);
        add(&resident, json!({"kind":"key","name":"Fixture token","values":{"value":TOKEN}}), Some(&ASKS_FIRST));

        let why = format!("Signing in with {PASSWORD} and {TOKEN} stopped working.");
        let shown = "Signing in with ••• and ••• stopped working.";
        let given = json!({"need": format!("a sign-in, not {PASSWORD}"), "why": why});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given, asks::Answer::default()).await;
        assert_eq!(asked.need.as_deref(), Some("a sign-in, not •••"));
        assert_eq!(asked.why.as_deref(), Some(shown));
        assert_eq!(asked.notice.title, "Scout needs a sign-in, not •••");
        assert_eq!(asked.notice.why.as_deref(), Some(shown));
        assert!(!asked.everywhere.contains(PASSWORD) && !asked.everywhere.contains(TOKEN));

        // A command's card says its why the same way. (Declined: it never runs.)
        let given = json!({"command": "true", "variables": {"TOKEN": "Fixture token"}, "why": why});
        let (asked, answered) = ask(root.path(), &resident, "vault_run", given, asks::Answer::default()).await;
        assert_eq!(asked.why.as_deref(), Some(shown));
        assert!(!asked.everywhere.contains(PASSWORD) && !asked.everywhere.contains(TOKEN));
        assert!(answered.is_error);

        // An item's name can be another item's value: hiding its own value doesn't bring it in.
        add(&resident, json!({"kind":"key","name":PASSWORD,"values":{"value":OTHER}}), None);
        let given = json!({"need": format!("a key like {OTHER}"), "why": format!("{OTHER} expired.")});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given, asks::Answer::default()).await;
        assert_eq!((asked.need.as_deref(), asked.why.as_deref()), (Some("a key like •••"), Some("••• expired.")));
        assert!(!asked.everywhere.contains(PASSWORD) && !asked.everywhere.contains(OTHER));

        // One that ends in a space, at the end of what it wrote, is still found.
        add(&resident, json!({"kind":"key","name":"Spaced","values":{"value":"quincejam "}}), None);
        let given = json!({"need": "a sign-in", "why": "It isn't quincejam "});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given, asks::Answer::default()).await;
        assert_eq!(asked.why.as_deref(), Some("It isn't •••"));

        // One that the length limit would cut through doesn't leave its beginning behind.
        let given = json!({"need": "a sign-in", "why": format!("{}{PASSWORD}", "a ".repeat(147))});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given, asks::Answer::default()).await;
        assert!(!asked.everywhere.contains(&PASSWORD[..4]));
    }

    /// A value written with other spacing than it's saved with (a tab for its space, a line break
    /// for its tab) doesn't show once the request is on one line, in its card, the bell or a
    /// notice. What the bot is told, and the request a retry finds, stay as they were.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_value_written_with_other_spacing_never_shows_on_one_line() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        add(&resident, json!({"kind":"key","name":"Spaced key","values":{"value":"plum tart quince"}}), None);
        add(&resident, json!({"kind":"note","name":"Tabbed note","values":{"text":"apple\tpear\nfig"}}), None);

        let why = "It's plum\ttart\nquince, then apple pear  fig, then apple\r\npear\tfig.";
        let given = json!({"need": "a key, not plum\ntart quince", "why": why, "name": "apple pear\tfig"});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given.clone(), asks::Answer::default()).await;
        assert_eq!(asked.need.as_deref(), Some("a key, not •••"));
        assert_eq!(asked.why.as_deref(), Some("It's •••, then •••, then •••."));
        assert_eq!(asked.notice.why.as_deref(), Some("It's •••, then •••, then •••."));
        for shown in ["plum tart", "tart quince", "apple pear", "pear fig"] {
            assert!(!asked.everywhere.contains(shown), "{shown}: {}", asked.everywhere);
        }
        // (A name that shows a value isn't suggested.)
        assert!(!asked.everywhere.contains("apple"), "{}", asked.everywhere);

        add(&resident, json!({"kind":"note","name":"Unicode spaces","values":{"text":"cherry\u{a0}lime\u{2028}berry"}}), None);
        let spaced = json!({"need": "cherry lime berry", "why": "plum\u{a0}tart\u{2028}quince"});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", spaced, asks::Answer::default()).await;
        for part in ["cherry", "lime", "berry", "plum", "tart", "quince"] {
            assert!(!asked.everywhere.contains(part));
        }

        // The same call is the same request; the bot is told the same as for words without a value.
        let (first, told) = leave(&resident, "vault_ask", given.clone()).await;
        assert_eq!(leave(&resident, "vault_ask", given).await.0, first);
        let plain = json!({"need": "a key, not plum\ntart pie", "why": "It expired.", "name": "apple pie"});
        let (other, plain_told) = leave(&resident, "vault_ask", plain).await;
        assert_ne!(other, first);
        assert_eq!(told, plain_told);
    }

    /// Everything Scout is told while it asks with guesses in its words, in a vault where the key
    /// "Orchard", which asks first, holds `saved`; and the mark its first request is kept under.
    async fn told_with(saved: &str) -> (Vec<String>, String) {
        let root = tempfile::tempdir().unwrap();
        let here = resident(root.path());
        here.with(|local| local.vault.make().map(drop)).unwrap();
        let key = add(&here, json!({"kind":"key","name":"Orchard","values":{"value":saved}}), Some(&ASKS_FIRST));
        let needs = |need: &str| json!({"need": need, "why": "The old one expired.", "kind": "api-key"});
        let mut all = Vec::new();

        let (first, told) = leave(&here, "vault_ask", needs(&format!("replace {PASSWORD}"))).await;
        all.push(told);
        // (The person does see the difference, so there's one to give away.)
        let question = here.broker.asks.list().remove(0);
        assert_eq!(question.need.as_deref(), Some(if saved == PASSWORD { "replace •••" } else { "replace plumtart" }));
        // The same call again is the same request; another is its own, though it may show the same.
        assert_eq!(leave(&here, "vault_ask", needs(&format!("replace {PASSWORD}"))).await.0, first);
        let (dots, told) = leave(&here, "vault_ask", needs("replace •••")).await;
        all.push(told);
        let (other, told) = leave(&here, "vault_ask", needs(&format!("replace {OTHER}"))).await;
        all.push(told);
        let (why, told) = leave(&here, "vault_ask", json!({"need": "a key", "why": format!("{PASSWORD} expired.")})).await;
        all.push(told);
        let run = json!({"command": "true", "variables": {"KEY": "Orchard"}, "why": format!("{PASSWORD} expired.")});
        let (command, told) = leave(&here, "vault_run", run.clone()).await;
        all.push(told);
        assert_eq!(leave(&here, "vault_run", run).await.0, command);
        let run = json!({"command": "true", "variables": {"KEY": "Orchard"}, "why": "••• expired."});
        let (command_dots, told) = leave(&here, "vault_run", run).await;
        all.push(told);
        let ids = [&first, &dots, &other, &why, &command, &command_dots];
        assert_eq!(ids.iter().collect::<std::collections::BTreeSet<_>>().len(), ids.len());

        // Its open requests, then each late answer, after a restart too.
        drop(here);
        let here = resident(root.path());
        assert_eq!(here.broker.asks.unreadable(), None);
        assert_eq!(leave(&here, "vault_ask", needs(&format!("replace {PASSWORD}"))).await.0, first);
        let mut listed = here.list_tool(&scout()).await.unwrap().text;
        for id in ids {
            assert!(listed.contains(id.as_str()));
            listed = listed.replace(id.as_str(), "<id>");
        }
        let mut listed: Vec<_> = listed.lines().map(str::to_owned).collect();
        listed.sort();
        all.extend(listed);
        for id in [&first, &why, &command, &command_dots, &dots] {
            all.push(late(&here, id, asks::Answer::default()).await);
        }
        let give = asks::Answer { decision: Decision::Once, item: Some(key.id), ..asks::Answer::default() };
        all.push(late(&here, &other, give).await);
        (all, question.words.expect("its mark"))
    }

    /// A value that asks first: what a bot is told of its requests is the same whether or not it
    /// wrote that value, so it can't try guesses.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_bot_isnt_told_whether_it_wrote_a_value_it_has_to_ask_for() {
        let (matching, mark) = told_with(PASSWORD).await;
        let (not_matching, other_mark) = told_with(OTHER).await;
        assert_eq!(matching, not_matching);
        let all = matching.join("\n");
        assert!(!all.contains(PASSWORD) && !all.contains("•••") && !all.contains("expired"), "{all}");
        assert!(all.contains("<id>: for an API key") && all.contains("<id>: to run a command with vault items"), "{all}");
        assert!(all.contains("(for an API key) was answered. The user didn't give you anything"), "{all}");
        assert!(all.contains("The user declined the request") && all.contains("The user gave you “Orchard”"), "{all}");
        // The same words under another vault's key: the mark alone can't be used to try guesses.
        assert_ne!(mark, other_mark);
    }

    /// Where the requests kept before this start can't be read, a bot's are refused: in the same
    /// words whether or not it wrote a saved value, with the kept ones left as they are.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_unreadable_journal_doesnt_tell_a_bot_whether_it_wrote_a_saved_value() {
        const DAMAGED: &str = r#"{"version":1,"entries":[{"quest"#;
        let mut told = Vec::new();
        for saved in [PASSWORD, OTHER] {
            let root = tempfile::tempdir().unwrap();
            let journal = root.path().join("home/run/vault-asks.json");
            std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
            std::fs::write(&journal, DAMAGED).unwrap();
            let here = resident(root.path());
            here.with(|local| local.vault.make().map(drop)).unwrap();
            add(&here, json!({"kind":"key","name":"Orchard","values":{"value":saved}}), Some(&ASKS_FIRST));

            let why = format!("{PASSWORD} expired.");
            let mut all = Vec::new();
            for (tool, args) in [
                ("vault_ask", json!({"need": format!("replace {PASSWORD}"), "why": why})),
                ("vault_run", json!({"command": "true", "variables": {"KEY": "Orchard"}, "why": why})),
            ] {
                let Err(refused) = call(&here, tool, &args, &CancellationToken::new()).await else { panic!("{tool} was answered") };
                assert_eq!(refused.message, "Couldn't read the vault's requests.");
                all.push(refused.message.into_owned());
            }
            let listed = here.list_tool(&scout()).await.unwrap().text;
            assert!(listed.contains("Ones you made before may still be waiting."), "{listed}");
            all.push(listed);
            assert!(here.broker.asks.list().is_empty());
            assert_eq!(std::fs::read_to_string(&journal).unwrap(), DAMAGED);
            let noted = std::fs::read_to_string(root.path().join("home/box/vault/activity.jsonl")).unwrap();
            assert_eq!(noted.contains(PASSWORD), saved != PASSWORD);
            told.push(all);
        }
        assert_eq!(told[0], told[1]);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_browser_offers_an_earlier_login_for_the_same_host_on_a_port() {
        let root = tempfile::tempdir().unwrap();
        let here = resident(root.path());
        here.with(|local| local.vault.make().map(drop)).unwrap();
        let login = |name: &str, site: &str| add(&here, json!({
            "kind":"login", "name":name, "sites":[site], "username":"Lee", "values":{"password":PASSWORD}
        }), None);
        let old = login("Local", "localhost");
        login("Another port", "localhost:3001");
        login("Another host", "example.org");
        let choices = here.browser_saved_choices("http://localhost:3000").await.unwrap();
        assert_eq!(choices.len(), 1);
        assert_eq!(choices[0]["id"], old.id);
        assert!(!choices[0].to_string().contains(PASSWORD));
        assert!(!old.usable_on("localhost:3000"));
    }

    /// A yes that comes late is for the call that asked: the same one uses it, one that only shows
    /// the same asks on its own.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_late_yes_is_used_by_the_same_call_alone() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let key = add(&resident, json!({"kind":"key","name":"Orchard","values":{"value":PASSWORD}}), Some(&ASKS_FIRST));
        let place = async |why: &str| {
            let (why, words) = resident.hear_why(&scout(), why).await.unwrap();
            Where { why: Some(why), words: Some(words), ..Where::default() }
        };
        let (same, alike) = (place("plumtart expired.").await, place("••• expired.").await);
        assert_eq!(same.why, alike.why);

        let stopped = async |place: &Where| {
            let (mut waiting, cancel) = (resident.session_waiting(), CancellationToken::new());
            let caller = scout();
            let (used, ()) = tokio::join!(resident.authorize(&key, &caller, place, false, &cancel), async {
                waiting.changed().await.unwrap();
                cancel.cancel();
            });
            assert!(used.is_err(), "it waits for the person");
        };
        stopped(&same).await;
        let id = resident.broker.asks.list()[0].id.clone();
        late(&resident, &id, asks::Answer { decision: Decision::Once, ..asks::Answer::default() }).await;
        stopped(&alike).await;
        let used = resident.authorize(&key, &scout(), &same, false, &CancellationToken::new()).await.unwrap();
        assert!(matches!(used, Ok(Allowed::Once)));
        // (Once: the next is asked about again.)
        stopped(&same).await;
    }

    /// Everything else stays as the bot wrote it, before there's a vault too; a value it may never
    /// read isn't looked for. It's answered as ever.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_without_a_value_its_bot_may_use_stays_as_written() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        let (need, why) = ("an API key for fixture.example.test", "The orchard report needs quincejam by Monday.");
        let given = json!({"need": need, "why": why, "kind": "api-key"});
        let (asked, _) = ask(root.path(), &resident, "vault_ask", given.clone(), asks::Answer::default()).await;
        assert_eq!((asked.need.as_deref(), asked.why.as_deref()), (Some(need), Some(why)));

        resident.with(|local| local.vault.make().map(drop)).unwrap();
        add(&resident, json!({"kind":"note","name":"Nobody's","values":{"text":"orchard"}}), Some(&[]));
        add(&resident, json!({"kind":"login","name":"Signing in only","sites":["fixture.example.test"],"values":{"password":"quincejam"}}), None);
        let body = json!({"kind":"key","name":"Fixture key","values":{"value":TOKEN},"who":[],"onlyHere":false});
        let saved = resident.add_item("fixture".into(), body.as_object().unwrap().clone()).await.unwrap();
        let id = saved["item"]["id"].as_str().unwrap();
        assert!(!saved.to_string().contains(TOKEN));
        let give = asks::Answer { decision: Decision::Once, item: Some(id.into()), ..asks::Answer::default() };
        let (asked, answered) = ask(root.path(), &resident, "vault_ask", given, give).await;
        assert_eq!((asked.need.as_deref(), asked.why.as_deref()), (Some(need), Some(why)));
        assert_eq!(asked.notice.title, format!("Scout needs {need}"));
        assert!(answered.text.contains("The user gave you “Fixture key”"), "{}", answered.text);
        assert!(!answered.text.contains(TOKEN));
        let key = resident.with(|local| local.vault.item(id)).unwrap().unwrap();
        assert!(resident.broker.has_once(&scout(), &key, true));
        assert!(!resident.broker.has_once(&scout(), &key, true));
        assert!(!resident.with(|local| local.vault.grants()).unwrap().iter().any(|grant| grant.item == id));
    }

    /// A vault that can't be read can't say what to hide: the request still reaches the person,
    /// without the bot's words.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_leaves_its_words_out_while_the_vault_cant_be_read() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("home/box/vault");
        let given = json!({"need": format!("a sign-in, not {PASSWORD}"), "why": format!("{PASSWORD} stopped working.")});
        let open = resident(root.path());
        open.with(|local| local.vault.make().map(drop)).unwrap();
        let item = add(&open, json!({"kind":"key","name":"Fixture key","values":{"value":PASSWORD}}), None);

        let left_out = |asked: &Asked| {
            assert_eq!((asked.need.as_deref(), asked.why.as_deref()), (None, Some(UNCHECKED)));
            assert_eq!(asked.notice.title, "Scout needs something from your vault");
            assert!(!asked.everywhere.contains(PASSWORD));
        };
        // One value it may use is damaged.
        std::fs::write(folder.join("values").join(&item.id), "damaged").unwrap();
        let (asked, _) = ask(root.path(), &open, "vault_ask", given.clone(), asks::Answer::default()).await;
        left_out(&asked);
        drop(open);

        // The vault is locked: its key is gone from the (stand-in) safe store. A repeated call is
        // still told from another one.
        std::fs::remove_file(folder.join("test-system-key")).unwrap();
        let locked = resident(root.path());
        assert!(locked.with(|local| Ok(local.vault.locked())).unwrap());
        let (asked, _) = ask(root.path(), &locked, "vault_ask", given.clone(), asks::Answer::default()).await;
        left_out(&asked);
        let (id, _) = leave(&locked, "vault_ask", given.clone()).await;
        assert_eq!(leave(&locked, "vault_ask", given).await.0, id);
        assert_ne!(leave(&locked, "vault_ask", json!({"need": "a sign-in", "why": "It expired."})).await.0, id);
    }

    /// Scout's requests as the app on this computer reads them.
    async fn cards(resident: &Arc<Resident>) -> Vec<Value> {
        use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
        let request = DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/sessions/{SESSION}/asks"),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let asks = resident.session_asks(&[SESSION.to_owned()], &request).await.ok().unwrap();
        asks.iter().map(|ask| serde_json::to_value(&ask.card).unwrap()).collect()
    }

    fn routes(resident: &Arc<Resident>) -> kuvo_server::Dispatcher {
        let mut registry = Registry::new();
        resident.register(&mut registry);
        registry.build(Default::default())
    }

    fn to_save(name: &str) -> Value {
        json!({"kind":"api-key","name":name,"need":"the staging key","why":"For the staging server."})
    }

    fn from_card(name: &str, value: &str) -> Value {
        json!({"kind":"key","name":name,"values":{"value":value},"who":[],"inlineKey":true})
    }

    fn reserving(name: &str, ticket: &str) -> Value {
        json!({"answer":"reserveSave","name":name,"session":SESSION,"ticket":ticket})
    }

    fn saved_as(saved: &Value, ticket: &str) -> Value {
        json!({"answer":"saved","ticket":ticket,"item":saved["item"]["id"],"changed":saved["item"]["changed"]})
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_save_request_never_grants_access_or_silently_replaces() {
        use super::super::pool_load_tests::post;

        for (kind, body, new) in [
            ("api-key", json!({"kind":"key","values":{"value":TOKEN}}), json!({"values":{"value":"another-fixture"}})),
            ("sign-in", json!({"kind":"login","sites":["example.test"],"values":{"password":PASSWORD}}), json!({"values":{"password":OTHER}})),
            ("ssh-key", json!({"kind":"key","generate":"ed25519"}), json!({})),
            ("file", json!({"kind":"file","fileName":"fixture","values":{"file":"YWJj"}}), json!({"values":{"file":"ZGVm"}})),
            ("note", json!({"kind":"note","values":{"text":OTHER}}), json!({"values":{"text":PASSWORD}})),
        ] {
            let root = tempfile::tempdir().unwrap();
            let resident = resident(root.path());
            resident.with(|local| local.vault.make().map(drop)).unwrap();
            let with = |more: Value| {
                let mut body = body.clone();
                body.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
                body["name"] = json!("Existing");
                body
            };
            let old = add(&resident, with(json!({})), None);
            let value = || resident.with(|local| local.vault.values(&old.id)).unwrap().into_values().next().unwrap();
            let before = value();
            assert!(!resident.with(|local| local.vault.grants()).unwrap().is_empty());
            resident.broker.allow_once(&scout(), &old);
            let routes = routes(&resident);
            let mut args = to_save("Existing");
            args["kind"] = json!(kind);
            let (id, _) = leave(&resident, "vault_ask_to_save", args).await;
            let path = format!("kuvo/vault/asks/{id}");
            let card = cards(&resident).await.remove(0);
            assert_eq!(card["saveItem"]["kind"], kind);
            assert!(card["addItem"].is_null() && card["addApiKey"].is_null());
            assert!(card["choices"].as_array().unwrap().iter().all(|c| c["answer"] == "reject"));
            for answer in ["reserveKey","once","always","allowKey"] {
                assert!(post(&routes, &path, json!({"answer":answer,"item":old.id,"session":SESSION,"ticket":"test"})).await.0.is_client_error());
            }
            let mut reserve = reserving("Existing", "test");
            let (status, taken) = post(&routes, &path, reserve.clone()).await;
            assert_eq!(status, 409);
            assert!(taken["saveConflict"] == card["saveConflict"]);
            let replace = &taken["saveConflict"]["replace"];
            assert!(replace.is_string());
            reserve["replaceSaved"] = replace.clone();
            assert_eq!(post(&routes, &path, reserve).await.0, 200);
            let mut body = with(new);
            body["who"] = json!([]);
            body["inlineKey"] = json!(true);
            assert!(post(&routes, "kuvo/vault/items", body.clone()).await.0.is_client_error());
            assert!(value().expose() == before.expose(), "a refused add changed the old value");
            body["replaceSaved"] = replace.clone();
            let (status, saved) = post(&routes, "kuvo/vault/items", body.clone()).await;
            assert_eq!(status, 200);
            assert!(saved["item"]["id"] == old.id);
            assert!(value().expose() != before.expose(), "the old value stayed");
            assert_eq!(post(&routes, "kuvo/vault/items", body).await.0, 409, "stale replacement");
            let mut finish = saved_as(&saved, "test");
            finish["answer"] = json!("allowKey");
            assert_eq!(post(&routes, &path, finish).await.0, 409);
            assert_eq!(post(&routes, &path, saved_as(&saved, "test")).await.0, 200);
            let saved = resident.with(|local| local.vault.item(&old.id)).unwrap().unwrap();
            assert!(!resident.broker.has_once(&scout(), &saved, false));
            assert!(resident.with(|local| local.vault.grants()).unwrap().is_empty());
            assert!(resident.authorize(&saved, &scout(), &Where::default(), false, &CancellationToken::new()).await.unwrap().is_err());
            assert!(resident.broker.asks.list().is_empty());
        }
    }

    /// Replace is for the very version the person was told of, and only for what was asked for.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_save_request_never_replaces_a_newer_version_or_another_kind() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let old = add(&resident, json!({"kind":"key","name":"Staging","values":{"value":TOKEN}}), None);
        add(&resident, json!({"kind":"note","name":"Notes","values":{"text":OTHER}}), None);
        let routes = routes(&resident);
        let (id, _) = leave(&resident, "vault_ask_to_save", to_save("STAGING")).await;
        let path = format!("kuvo/vault/asks/{id}");
        let seen = cards(&resident).await[0]["saveConflict"]["replace"].clone();
        resident.with(|local| local.vault.change(&old.id, json!({"values":{"value":"changed-meanwhile"}}).as_object().unwrap().clone(), 2)).unwrap();
        let mut reserve = reserving("STAGING", "one");
        reserve["replaceSaved"] = seen.clone();
        let (status, again) = post(&routes, &path, reserve.clone()).await;
        assert_eq!(status, 409);
        assert!(again["saveConflict"]["replace"].is_string() && again["saveConflict"]["replace"] != seen);
        // Changed between the choice and the save, too.
        reserve["replaceSaved"] = again["saveConflict"]["replace"].clone();
        assert_eq!(post(&routes, &path, reserve.clone()).await.0, 200);
        resident.with(|local| local.vault.change(&old.id, json!({"values":{"value":"changed-again"}}).as_object().unwrap().clone(), 3)).unwrap();
        let mut body = from_card("STAGING", "fixture-new-value");
        body["replaceSaved"] = reserve["replaceSaved"].clone();
        assert_eq!(post(&routes, "kuvo/vault/items", body).await.0, 409);
        assert!(resident.with(|local| local.vault.values(&old.id)).unwrap()["value"].expose() == "changed-again");
        assert!(!resident.with(|local| local.vault.grants()).unwrap().is_empty(), "nothing was replaced, and its access stays");
        assert_eq!(post(&routes, &path, json!({"answer":"releaseKey","ticket":"one"})).await.0, 200);

        let (status, other) = post(&routes, &path, reserving("notes", "two")).await;
        assert_eq!(status, 409);
        assert!(other["saveConflict"]["replace"].is_null(), "a note is never replaced with a key");
        assert_eq!(other["saveConflict"]["copy"], "notes (2)");
    }

    /// Two requests for one name: each is the person's own decision, and the second never lands on
    /// what the first one saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn two_save_requests_for_one_name_never_overwrite_each_other() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let routes = routes(&resident);
        let (one, _) = leave(&resident, "vault_ask_to_save", to_save("Staging")).await;
        assert_eq!(leave(&resident, "vault_ask_to_save", to_save("Staging")).await.0, one, "the same request, not another card");
        let mut args = to_save("Staging");
        args["why"] = json!("For the nightly run.");
        let (two, _) = leave(&resident, "vault_ask_to_save", args).await;
        assert_ne!(one, two);
        let (one, two) = (format!("kuvo/vault/asks/{one}"), format!("kuvo/vault/asks/{two}"));
        assert_eq!(post(&routes, &one, reserving("Staging", "one")).await.0, 200);
        assert_eq!(post(&routes, &two, reserving("Staging", "two")).await.0, 200, "the name is still free");
        let (status, first) = post(&routes, "kuvo/vault/items", from_card("Staging", "fixture-first")).await;
        assert_eq!(status, 200);
        assert_eq!(post(&routes, "kuvo/vault/items", from_card("staging", "fixture-second")).await.0, 409);
        // One's receipt is never the other's: the second asked for a save of its own.
        assert_eq!(post(&routes, &two, saved_as(&first, "one")).await.0, 404);
        assert_eq!(post(&routes, &one, saved_as(&first, "one")).await.0, 200);
        assert_eq!(post(&routes, &two, json!({"answer":"releaseKey","ticket":"two"})).await.0, 200);
        let card = cards(&resident).await.remove(0);
        assert_eq!(card["saveConflict"]["copy"], "Staging (2)");
        assert_eq!(post(&routes, &two, reserving("Staging (2)", "two")).await.0, 200);
        let (_, second) = post(&routes, "kuvo/vault/items", from_card("Staging (2)", "fixture-second")).await;
        assert_eq!(post(&routes, &two, saved_as(&second, "two")).await.0, 200);
        let id = first["item"]["id"].as_str().unwrap();
        assert!(resident.with(|local| local.vault.values(id)).unwrap()["value"].expose() == "fixture-first");
        assert!(resident.with(|local| local.vault.grants()).unwrap().is_empty());
    }

    /// The box restarts while a request to save waits, and again while it's being saved.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_save_request_is_answered_after_a_restart_and_an_interrupted_save_says_so() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let before = resident(root.path());
        before.with(|local| local.vault.make().map(drop)).unwrap();
        let (id, _) = leave(&before, "vault_ask_to_save", to_save("Staging")).await;
        let (cut, _) = leave(&before, "vault_ask_to_save", to_save("Nightly")).await;
        drop(before);

        let here = resident(root.path());
        assert_eq!(cards(&here).await.len(), 2);
        let there = routes(&here);
        let path = format!("kuvo/vault/asks/{id}");
        assert_eq!(post(&there, &path, reserving("Release key", "one")).await.0, 200);
        let (_, saved) = post(&there, "kuvo/vault/items", from_card("Release key", "fixture-restarted")).await;
        assert_eq!(post(&there, &path, saved_as(&saved, "one")).await.0, 200);
        let told = here.broker.asks.deliveries().into_iter().find(|(ask, _)| ask.id == id).unwrap().1;
        assert!(told.contains("“Release key”") && told.contains("weren't given access") && !told.contains("fixture-restarted"), "{told}");

        let path = format!("kuvo/vault/asks/{cut}");
        assert_eq!(post(&there, &path, reserving("Nightly", "two")).await.0, 200);
        assert_eq!(post(&there, "kuvo/vault/items", from_card("Nightly", "fixture-cut-short")).await.0, 200);
        drop((there, here));
        let after = resident(root.path());
        assert!(cards(&after).await.is_empty(), "it isn't asked for twice");
        let told = after.broker.asks.deliveries().into_iter().find(|(ask, _)| ask.id == cut).unwrap().1;
        assert!(told.contains("couldn't confirm") && told.contains("ask the user"), "{told}");
        assert!(after.with(|local| local.vault.grants()).unwrap().is_empty());
        let kept = std::fs::read_to_string(root.path().join("home/run/vault-asks.json")).unwrap();
        assert!(!kept.contains("fixture-"), "a value is in the journal");
    }

    /// It's saved, and the request's file can't be written just then: the request isn't open again,
    /// and the same receipt counts once it can be, also a second time.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_saved_request_never_opens_again_when_its_receipt_cant_be_kept() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let routes = routes(&resident);
        let (id, _) = leave(&resident, "vault_ask_to_save", to_save("Staging")).await;
        let path = format!("kuvo/vault/asks/{id}");
        assert_eq!(post(&routes, &path, reserving("Staging", "one")).await.0, 200);
        let (_, saved) = post(&routes, "kuvo/vault/items", from_card("Staging", "fixture-receipt")).await;
        let held = kuvo_store::locks::try_file_lock(&root.path().join("home/run/vault-asks.lock")).unwrap();
        assert!(!post(&routes, &path, saved_as(&saved, "one")).await.0.is_success());
        drop(held);
        assert!(!post(&routes, &path, json!({"answer":"no"})).await.0.is_success(), "it can't be declined: it's saved");
        assert!(!post(&routes, &path, reserving("Staging 2", "two")).await.0.is_success(), "nor saved again");
        assert!(!post(&routes, &path, saved_as(&saved, "two")).await.0.is_success());
        for _ in 0..2 { assert_eq!(post(&routes, &path, saved_as(&saved, "one")).await.0, 200); }
        assert!(!post(&routes, &path, saved_as(&saved, "two")).await.0.is_success(), "another's ticket");
        let told = resident.broker.asks.deliveries().into_iter().find(|(ask, _)| ask.id == id).unwrap().1;
        assert!(told.contains("saved it in the Vault"), "{told}");
    }

    /// The key pasted where its name goes: refused, since the agent is told the name.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_value_pasted_as_the_name_is_never_saved_or_told() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let routes = routes(&resident);
        let (id, _) = leave(&resident, "vault_ask_to_save", to_save("Staging")).await;
        let path = format!("kuvo/vault/asks/{id}");
        for name in [TOKEN.to_owned(), format!("Staging {TOKEN}")] {
            assert_eq!(post(&routes, &path, reserving(&name, "one")).await.0, 200);
            let mut file = from_card(&name, "");
            file["kind"] = json!("file");
            file["values"] = json!({"file": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, TOKEN)});
            for body in [from_card(&name, TOKEN), file] {
                let (status, refused) = post(&routes, "kuvo/vault/items", body).await;
                assert_eq!(status, 400);
                assert!(!refused.to_string().contains(TOKEN));
            }
            assert_eq!(post(&routes, &path, json!({"answer":"releaseKey","ticket":"one"})).await.0, 200);
        }
        assert!(resident.with(|local| local.vault.items()).unwrap().is_empty());
        assert!(!std::fs::read_to_string(root.path().join("home/run/vault-asks.json")).unwrap().contains(TOKEN));
        // (A short value turns up in ordinary names.)
        assert_eq!(post(&routes, "kuvo/vault/items", from_card("test server", "test")).await.0, 200);
    }

    async fn inline_request(root: &Path) -> (Arc<Resident>, kuvo_server::Dispatcher, String) {
        let resident = resident(root);
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let (id, _) = leave(&resident, "vault_ask", json!({"kind":"api-key","name":"Staging","need":"a key","why":"Check limits"})).await;
        let mut registry = Registry::new();
        resident.register(&mut registry);
        (resident, registry.build(Default::default()), id)
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inline_save_gives_only_the_new_id_even_when_the_requested_name_exists() {
        use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
        use super::super::pool_load_tests::post;

        for (kind, mut body) in [
            ("api-key", json!({"kind":"key","values":{"value":TOKEN}})),
            ("sign-in", json!({"kind":"login","sites":["example.test"],"values":{"password":PASSWORD}})),
            ("ssh-key", json!({"kind":"key","generate":"ed25519"})),
            ("file", json!({"kind":"file","fileName":"fixture","values":{"file":"YWJj"}})),
            ("note", json!({"kind":"note","values":{"text":OTHER}})),
        ] {
            let root = tempfile::tempdir().unwrap();
            let resident = resident(root.path());
            resident.with(|local| local.vault.make().map(drop)).unwrap();
            body["name"] = json!("Existing");
            let old = add(&resident, body.clone(), Some(&[]));
            let mut registry = Registry::new();
            resident.register(&mut registry);
            let routes = registry.build(Default::default());
            let request = DispatchRequest {
                method: http::Method::GET,
                path: format!("kuvo/sessions/{SESSION}/asks"),
                headers: Default::default(),
                body: Default::default(),
                caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
            };
            for name in ["Missing", "Existing", old.id.as_str()] {
                let args = json!({"kind":kind,"name":name,"need":"a new item","why":"Test"});
                let (id, _) = leave(&resident, "vault_ask", args).await;
                let path = format!("kuvo/vault/asks/{id}");
                let cards = resident.session_asks(&[SESSION.to_owned()], &request).await.ok().unwrap();
                let card = &cards[0].card;
                assert_eq!(card.id, id);
                assert!(card.choices.iter().any(|choice| choice.item.as_ref() == Some(&old.id)));
                assert_eq!(card.posted, Some(true));
                assert_eq!(card.suggested_item.as_ref(), (name == "Existing").then_some(&old.id));
                let offered = serde_json::to_value(card).unwrap();
                let form = if kind == "api-key" { &offered["addApiKey"] } else {
                    assert!(offered["addApiKey"].is_null());
                    assert_eq!(offered["addItem"]["kind"], kind);
                    &offered["addItem"]["form"]
                };
                let suggested = form["name"].as_str().expect("inline entry");
                assert_ne!(suggested, old.name);
                assert_ne!(suggested, old.id, "the old ID takes precedence in lookup by name");
                if name == "Missing" { assert_eq!(suggested, name); }
                assert_eq!(post(&routes, &path, json!({"answer":"once"})).await.0, 400);
                assert_eq!(post(&routes, &path, json!({"answer":"reserveKey","session":SESSION,"ticket":"test"})).await.0, 200);
                assert!(!resident.broker.has_once(&scout(), &old, false));
                let stale = json!({"answer":"allowKey","ticket":"test","item":old.id,"changed":old.changed});
                assert_eq!(post(&routes, &path, stale).await.0, 409);
                assert_eq!(resident.broker.asks.list()[0].id, id);
                body["name"] = json!(suggested);
                body["who"] = json!([]);
                body["inlineKey"] = json!(true);
                let (status, saved) = post(&routes, "kuvo/vault/items", body.clone()).await;
                assert_eq!(status, 200);
                let item = &saved["item"];
                let saved = resident.with(|local| local.vault.item(item["id"].as_str().unwrap())).unwrap().unwrap();
                assert_ne!(saved.id, old.id);
                assert!(!resident.broker.has_once(&scout(), &saved, false));
                let finish = json!({"answer":"allowKey","ticket":"test","item":saved.id,"changed":saved.changed});
                assert_eq!(post(&routes, &path, finish).await.0, 200);
                assert!(resident.broker.has_once(&scout(), &saved, true));
                assert!(!resident.broker.has_once(&scout(), &old, false));
                assert!(resident.broker.asks.list().is_empty());
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inline_key_reservation_excludes_withdrawal_and_decline() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let (resident, routes, id) = inline_request(root.path()).await;
        let path = format!("kuvo/vault/asks/{id}");
        let reserve = json!({"answer":"reserveKey","session":SESSION,"ticket":"test"});
        assert_eq!(post(&routes, &path, reserve.clone()).await.0, 200);
        assert!(!resident.cancel_session_ask(SESSION, &id));
        let restarted = asks::Book::new(&root.path().join("home"));
        assert!(restarted.list().is_empty());
        assert!(!restarted.cancel_for(SESSION, &id));
        assert_ne!(post(&routes, &path, json!({"answer":"no"})).await.0, 200);
        assert_eq!(post(&routes, &path, json!({"answer":"releaseKey","ticket":"test"})).await.0, 200);
        assert!(resident.cancel_session_ask(SESSION, &id));
        assert_ne!(post(&routes, &path, reserve).await.0, 200);
        assert!(resident.with(|local| local.vault.items()).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inline_key_answer_waits_for_the_exact_copy() {
        use super::super::pool_load_tests::post;
        let root = tempfile::tempdir().unwrap();
        let (resident, routes, id) = inline_request(root.path()).await;
        let path = format!("kuvo/vault/asks/{id}");
        let reserve = json!({"answer":"reserveKey","session":SESSION,"ticket":"test"});
        assert_eq!(post(&routes, &path, reserve).await.0, 200);
        use super::super::copies::{Catalogue, Edit};
        let given = json!({"kind":"key","name":"Staging","values":{"value":TOKEN},"inlineKey":true});
        let proposal = resident.with(|local| local.vault.prepare_fleet_edit(
            "setup", "main", &Catalogue::default(), "mac".into(), Edit::Add(given.as_object().unwrap().clone(), Some(vec![]))
        )).unwrap();
        let key = proposal.item.unwrap();
        let mut catalogue = Catalogue::default();
        catalogue.items.push(key.clone());
        resident.with(|local| local.vault.set_fleet_fence("setup", "peer", &Arc::new(catalogue.clone()), None)).unwrap();
        let finish = json!({"answer":"allowKey","ticket":"test","item":key.id,"changed":key.changed,"revision":key.revision});
        assert_eq!(post(&routes, &path, finish.clone()).await.0, 425);
        assert!(resident.broker.asks.deliveries().is_empty());
        resident.with(|local| local.vault.install_fleet_copy(
            key.clone(), proposal.values.unwrap(), Some(vec![]), None, false, "peer"
        )).unwrap();
        let mut stale = finish.clone();
        stale["revision"] = json!("old");
        assert_eq!(post(&routes, &path, stale).await.0, 409);
        assert!(resident.broker.asks.deliveries().is_empty());
        assert_eq!(post(&routes, &path, finish).await.0, 200);
        assert!(resident.broker.has_once(&scout(), &key, true));
        assert!(resident.broker.asks.deliveries()[0].1.contains("Staging"));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn inline_key_once_does_not_cover_a_replacement() {
        let root = tempfile::tempdir().unwrap();
        let resident = resident(root.path());
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        let key = add(&resident, json!({"kind":"key","name":"Staging","values":{"value":TOKEN}}), Some(&[]));
        let give = asks::Answer { decision: Decision::Once, item: Some(key.id.clone()), ..Default::default() };
        ask(root.path(), &resident, "vault_ask", json!({"kind":"api-key","need":"a key","why":"Check limits"}), give).await;
        let replacement = resident.with(|local| local.vault.change(&key.id,
            json!({"values":{"value":"replacement"}}).as_object().unwrap().clone(), key.changed)).unwrap();
        assert!(resident.with(|local| local.vault.values_for_use(&key)).is_err());
        assert!(resident.authorize(&replacement, &scout(), &Where::default(), false, &CancellationToken::new()).await.unwrap().is_err());
    }


    #[tokio::test(flavor = "multi_thread")]
    async fn a_standing_grant_never_answers_another_item_request() {
        let root = tempfile::tempdir().unwrap();
        let here = resident(root.path());
        here.with(|local| local.vault.make().map(drop)).unwrap();
        let old = add(&here, json!({"kind":"key","name":"BOAT_API_KEY","sites":["boat.test"],"values":{"value":TOKEN}}), Some(&[]));
        let mut args = json!({"kind":"api-key","name":"BOAT_API_KEY","need":"a key","why":"Check limits."});
        let give = asks::Answer { decision: Decision::Always, item: Some(old.id.clone()), ..Default::default() };
        ask(root.path(), &here, "vault_ask", args.clone(), give).await;
        let grants = here.with(|local| local.vault.grants()).unwrap();
        assert!(scout().grant(&old, &grants, false) == Some(How::Own));
        args["name"] = json!("BOAT_SERVICE_KEY");
        for site in [json!("boat.test"), Value::Null, json!("api.boat.test")] {
            args["site"] = site;
            let (_, answer) = ask(root.path(), &here, "vault_ask", args.clone(), asks::Answer::default()).await;
            assert!(!answer.text.contains(&old.name));
            assert!(!here.broker.has_once(&scout(), &old, false));
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn request_metadata_keeps_values_out_of_activity_and_pending_cards() {
        let root = tempfile::tempdir().unwrap();
        let here = resident(root.path());
        here.with(|local| local.vault.make().map(drop)).unwrap();
        let value = "fixturehidden123";
        add(&here, json!({"kind":"key","name":"Old","values":{"value":value}}), None);
        for (field, input) in [("name", format!("../{value}")), ("site", format!("{value}.example.test"))] {
            let mut args = json!({"need":"a key","why":"Check limits.","kind":"api-key"});
            args[field] = json!(input);
            let (asked, _) = ask(root.path(), &here, "vault_ask", args, asks::Answer::default()).await;
            assert!(!asked.everywhere.contains(value), "value escaped through {field}");
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_catalogued_key_still_arriving_is_already_taken() {
        use super::super::{copies::{Catalogue, Edit}, pool_load_tests::post};
        use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
        let root = tempfile::tempdir().unwrap();
        let (resident, routes, id) = inline_request(root.path()).await;
        let given = json!({"kind":"key","name":"Staging","values":{"value":TOKEN}});
        let proposal = resident.with(|local| local.vault.prepare_fleet_edit(
            "setup", "main", &Catalogue::default(), "mac".into(), Edit::Add(given.as_object().unwrap().clone(), Some(vec![]))
        )).unwrap();
        let old = proposal.item.unwrap();
        let catalogue = Catalogue { items: vec![old.clone()], ..Default::default() };
        resident.with(|local| local.vault.set_fleet_fence("setup", "peer", &Arc::new(catalogue.clone()), None)).unwrap();
        let request = DispatchRequest {
            method: http::Method::GET,
            path: format!("kuvo/sessions/{SESSION}/asks"),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let cards = resident.session_asks(&[SESSION.to_owned()], &request).await.ok().unwrap();
        let path = format!("kuvo/vault/asks/{id}");
        assert_eq!(post(&routes, &path, json!({"answer":"reserveKey","session":SESSION,"ticket":"test"})).await.0, 200);
        resident.with(|local| local.vault.install_fleet_copy(
            old.clone(), proposal.values.unwrap(), Some(vec![]), None, false, "peer"
        )).unwrap();
        let finish = json!({"answer":"allowKey","ticket":"test","item":old.id,"changed":old.changed,"revision":old.revision});
        let status = post(&routes, &path, finish).await.0;
        assert!(!resident.broker.has_once(&scout(), &old, false), "existing copy accepted as new");
        assert_eq!(status, 409);
        assert_eq!(serde_json::to_value(&cards[0].card).unwrap()["addApiKey"]["name"], "Staging (2)");
    }
}
