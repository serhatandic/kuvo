//! Vault-owned session cards and replies. The engine owns session visibility.
use std::{collections::HashSet, sync::Arc};

use http::{Method, StatusCode};
use kuvo_protocol::{
    json::{Null, Nullable},
    routes::types::{
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermissionChoicesItem as Choice,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemPermissionChoicesItemAnswer as ChoiceAnswer,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVaultNeed as Need,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVaultAddApiKey as Form,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVaultAddItem as AddItem,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVaultSaveConflict as SaveConflict,
        GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVaultAddItemKind as Input,
    },
};
use kuvo_server::{DispatchRequest, Refusal};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{
    Error, Item, Resident,
    asks::{Answer, AskKind, Decision, Question},
    store::missing,
};

pub use kuvo_protocol::routes::types::GetKuvoPeerSessionComputerSessionAsksStatus200AsksItemVault as VaultCard;

pub struct VaultAsk {
    pub at: u64,
    pub card: VaultCard,
    pub caller: VaultAskCaller,
}

/// The card's session is the conversation that owns the ask. The caller can
/// be a child of that conversation, a bot, or a seat belonging to a chat.
pub struct VaultAskCaller {
    pub session: Option<String>,
    pub bot: Option<String>,
    pub group: Option<String>,
}

/// An ask waiting on the person, with what its notice says: only names (the bot's, the items'),
/// never a value. `title` is its card's own line ("Scout needs a GitHub sign-in"), `why` what the
/// agent said it's for.
#[derive(Clone)]
pub struct VaultWaiting {
    pub id: String,
    pub session: String,
    pub at: u64,
    pub need: VaultNeed,
    pub posted: bool,
    pub title: String,
    pub why: Option<String>,
    pub group: Option<String>,
    pub group_name: Option<String>,
}

/// Whether an ask is for an item to be given (`vault_ask`) or for using one it may ask about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultNeed {
    Use,
    Item,
}

#[derive(Clone, Copy)]
pub enum VaultDecision {
    Once,
    Always,
    Reject,
}

pub struct VaultAskReply<'a> {
    pub session: &'a str,
    pub id: &'a str,
    pub decision: VaultDecision,
    pub item: Option<&'a str>,
    pub request: &'a DispatchRequest,
    pub cancel: &'a CancellationToken,
}

const NOT_A_CLIENT: &str =
    "Answer it in the Kuvo app: only the app on this computer, or on a computer paired with it, can answer it.";
pub(super) const NOT_ASKED_KIND: &str = "That isn’t the kind of item it asked for.";
const LOCKED: &str = "This computer’s vault is locked: unlock it to give it an item.";
const LOCKED_TO_SAVE: &str = "This computer’s vault is locked: unlock it to save this.";
const NEWER_APP: &str = "This app can’t save it yet. Save it in the Kuvo app on a computer with the latest version.";

impl Resident {
    pub async fn session_asks(
        &self,
        sessions: &[String],
        viewer: &DispatchRequest,
    ) -> Result<Vec<VaultAsk>, Refusal> {
        let asks = self
            .broker
            .asks
            .list()
            .into_iter()
            .filter(|ask| {
                ask.session
                    .as_ref()
                    .is_some_and(|session| sessions.contains(session))
            })
            .collect::<Vec<_>>();
        if asks.is_empty() {
            return Ok(Vec::new());
        }
        let viewer = viewer.clone();
        self.block(move |local| {
            // Answer routes first render the live offered choices. The decision
            // consumes their request proof after checking the card.
            let client = local
                .clients
                .check_client(&mut local.vault, &viewer, viewer.method != Method::POST)
                .is_some();
            let locked = local.vault.locked();
            let (items, taken) = if client && !locked && asks.iter().any(|ask| matches!(ask.kind, AskKind::Item | AskKind::Save)) {
                entry_names(&mut local.vault)?
            } else {
                (Vec::new(), HashSet::new())
            };
            Ok(asks
                .iter()
                .filter_map(|ask| {
                    Some(VaultAsk {
                        at: ask.at,
                        card: card(ask, ask.session.clone()?, client, locked, &items, &taken),
                        caller: VaultAskCaller {
                            session: ask.caller_session.clone(),
                            bot: ask.bot.clone(),
                            group: ask.group.clone(),
                        },
                    })
                })
                .collect())
        })
        .await
        .map_err(Into::into)
    }

    /// Why some of what `session` asks of the vault may be missing from its cards: the requests kept
    /// before this start couldn't be read. Whose they were isn't known, so it's said of each.
    pub fn requests_unreadable(&self) -> Option<String> {
        self.broker.asks.unreadable().map(str::to_owned)
    }

    pub async fn decide_session_ask(&self, reply: VaultAskReply<'_>) -> Result<(), Refusal> {
        let (session, id, decision, item) = (
            reply.session.to_owned(),
            reply.id.to_owned(),
            reply.decision,
            reply.item.map(str::to_owned),
        );
        let (request, cancel) = (reply.request.clone(), reply.cancel.clone());
        let result = self.on_lane(move |resident| resident.with(|local| {
            let reply = VaultAskReply {
                session: &session,
                id: &id,
                decision,
                item: item.as_deref(),
                request: &request,
                cancel: &cancel,
            };
            if reply.cancel.is_cancelled() {
                return Err(stopped());
            }
            let by = local.client(reply.request)?;
            let ask = resident
                .broker
                .asks
                .list()
                .into_iter()
                .find(|ask| ask.id == reply.id && ask.session.as_deref() == Some(reply.session))
                .ok_or_else(gone)?;
            let decision = match reply.decision {
                VaultDecision::Once => Decision::Once,
                VaultDecision::Always if ask.always && ask.group.is_none() => Decision::Always,
                VaultDecision::Always => {
                    return Err(Error::refused(400, "This ask can be given once."));
                }
                VaultDecision::Reject => Decision::No,
            };
            if decision != Decision::No && matches!(ask.kind, AskKind::Item) && reply.item.is_none()
            {
                return Err(Error::refused(400, "Say which item to give it."));
            }
            if reply.item.is_some()
                && (matches!(ask.kind, AskKind::Use) || decision == Decision::No)
            {
                return Err(Error::refused(400, "This answer doesn't choose an item."));
            }
            if let Some(item) = reply.item {
                let item = local.vault.item(item)?.ok_or_else(missing)?;
                if !item.for_agents() { return Err(Error::refused(400, super::tools::NOT_FOR_AGENTS)); }
                if !ask.accepts(&item) { return Err(Error::refused(400, NOT_ASKED_KIND)); }
            }
            if reply.cancel.is_cancelled() {
                return Err(stopped());
            }
            resident.broker.asks.reply(reply.id, Some(reply.session), Answer {
                decision, item: reply.item.map(str::to_owned), by: Some(by), ..Answer::default()
            })
        }))
        .await?;
        self.finish_reply(result).await.map_err(Into::into)
    }

    // The answer was authenticated and validated while the card was still open.
    // A late answer notifies the original conversation; it never runs an old command.
    pub(super) async fn finish_reply(&self, reply: super::asks::Reply) -> Result<(), Error> {
        let super::asks::Reply::Detached(question, answer, _claim) = reply else { return Ok(()); };
        let id = question.id.clone();
        let result = async {
            let resident = self.me.upgrade().ok_or_else(stopped)?;
            let session = question.session.as_deref().ok_or_else(gone)?;
            let caller = self.broker.reader.caller(session).await;
            // Don't turn stored names into authority: identify the live conversation again.
            if caller.root != session || caller.bot.as_ref().map(|bot| bot.id.as_str()) != question.bot.as_deref()
                || caller.group.as_ref().is_some_and(|group| question.group.as_ref() != Some(group)) {
                return Err(Error::refused(409, "Couldn't confirm who asked for this yet."));
            }
            let transient = question.kind == AskKind::Use && answer.decision != Decision::No
                || question.kind == AskKind::Item && answer.decision == Decision::Once;
            let mut retry = None;
            let mut once_item = None;
            let to = question.bot_name.clone().or_else(|| question.session_name.clone()).unwrap_or_else(|| "the agent".to_owned());
            let how_long = if answer.decision == Decision::Always { "from now on" } else { "this once" };
            let mut given = None;
            let mut came = match question.kind {
                AskKind::Use if answer.decision == Decision::No => "Not allowed.".to_owned(),
                AskKind::Use => format!("Allowed, {how_long}."),
                AskKind::Item => "Not given.".to_owned(),
                AskKind::Save => "Not saved.".to_owned(),
            };
            let response = match question.kind {
                AskKind::Save => {
                    given = answer.saved_name;
                    if let Some(name) = &given {
                        came = "You saved it in your Vault.".into();
                        format!("The user saved it in the Vault as “{name}”. You weren't given access to it.")
                    } else {
                        "The user chose not to save it. Go on without it.".to_owned()
                    }
                }
                AskKind::Item => {
                    let added = answer.saved.is_some();
                    let (response, once, name) = resident.give_item(&caller, answer).await?;
                    if name.is_some() {
                        came = if added { format!("You added it to your Vault for {to}, {how_long}.") } else { format!("You gave it to {to}, {how_long}.") };
                    }
                    (given, once_item) = (name, once);
                    response.text
                },
                AskKind::Use => {
                    let response = if answer.decision == Decision::No {
                        "The user declined the request. Do not retry it unless the user asks.".to_owned()
                    } else {
                        let retry = if question.context.is_some() {
                            "Repeat the identical invocation if you still need it; the box will check the current rules and use the answer if it still matches."
                        } else {
                            "The original invocation is no longer running. Ask again if you still need it."
                        };
                        format!("The user approved the request, but the original invocation is no longer running. {retry}")
                    };
                    retry = Some(answer);
                    response
                }
            };
            let caveat = if transient || once_item.is_some() {
                " One-use consent may no longer be available if this computer restarts again or the conversation stays stopped; check it before continuing, and request fresh consent if necessary."
            } else { "" };
            self.broker.asks.land(&question, given.as_deref(), &came);
            self.broker.asks.finish(&id, format!("Vault request {id} ({}) was answered. {response}{caveat}", plain(&question)), || {
                if let Some(answer) = retry { self.broker.asks.approve_retry(question, answer); }
                if let Some(item) = once_item { self.broker.allow_once(&caller, &item); }
            })
        }.await;
        result
    }

    /// Why `item`, which an ask's card no longer offers, can't be given: the vault locked
    /// meanwhile, or the item's gone. None where it could be (the card's answers then say why not).
    pub async fn item_refusal(&self, item: &str) -> Option<Refusal> {
        let item = item.to_owned();
        self.block(move |local| {
            if local.vault.locked() {
                return Err(Error::refused(StatusCode::LOCKED.as_u16(), LOCKED));
            }
            // (One it can't read is as good as gone.)
            local.vault.item(&item).ok().flatten().ok_or_else(missing).map(drop)
        })
        .await
        .err()
        .map(Into::into)
    }

    /// The card can sit in a parent conversation. Only the original
    /// caller, including after a restart, may take it back.
    pub fn has_open_for(&self, session: &str) -> bool {
        self.broker.asks.events().borrow().iter().any(|ask| ask.asked_by(session))
    }

    pub fn open_for(&self, session: &str) -> Vec<(String, String)> {
        self.broker.asks.events().borrow().iter().filter(|ask| ask.asked_by(session))
            .map(|ask| (ask.id.clone(), plain(ask))).collect()
    }

    /// Explicit withdrawal: an ask from another session stays open.
    pub fn cancel_session_ask(&self, session: &str, id: &str) -> bool {
        self.broker.asks.cancel_for(session, id)
    }

    /// A completed bot deletion also withdraws its requests and pending replies.
    pub fn withdraw_bot(&self, id: &str) -> Result<(), Error> {
        self.broker.asks.withdraw_bot(id)
    }

    /// A deleted conversation's own requests go with it.
    pub fn withdraw_session(&self, session: &str) -> Result<(), Error> {
        self.broker.asks.withdraw_session(session)
    }

    /// A watch snapshot lets consumers compute additions and removals even if
    /// several asks changed before they could read the latest update.
    pub fn session_waiting(&self) -> watch::Receiver<Arc<Vec<VaultWaiting>>> {
        self.broker.asks.waiting()
    }
}

fn stopped() -> Error {
    Error::refused(409, "The vault's answer was cancelled.")
}

fn gone() -> Error {
    Error::refused(
        StatusCode::NOT_FOUND.as_u16(),
        "That vault ask is no longer waiting.",
    )
}

/// A vault card's `kind`, by its word: the generator shares that one-word type with every route
/// that says "vault" and names it by position only, which moves as routes are added.
fn vault_kind<T: serde::de::DeserializeOwned>() -> T {
    serde_json::from_value(serde_json::Value::from("vault")).expect("a vault card's kind is \"vault\"")
}

/// A request as the agent that made it is told of it (`vault_items`, a late answer): its kind,
/// never its title or why. Those are shown with values hidden, and an agent that could compare them
/// with what it wrote would learn that it had guessed one.
pub(super) fn plain(ask: &Question) -> String {
    match ask.kind {
        AskKind::Use if ask.command.is_some() => "to run a command with vault items".into(),
        AskKind::Use => "to use a vault item".into(),
        AskKind::Save => "to save an item".into(),
        AskKind::Item => match ask.wanted_words() {
            Some(what) => format!("for {} {what}", if what.ends_with("key") { "an" } else { "a" }),
            None => "for a vault item".into(),
        },
    }
}

/// An ask's one line, as its card and its notice say it: who asks, and for which item.
pub(super) fn title(ask: &Question) -> String {
    let asker = ask
        .bot_name
        .as_deref()
        .or(ask.session_name.as_deref())
        .unwrap_or("An agent");
    match ask.kind {
        AskKind::Use if ask.command.is_some() => {
            format!("{asker} wants to run a command with {}", quoted(&ask.item_names))
        }
        AskKind::Use => format!(
            "{asker} wants to use {}",
            ask.item_name.as_deref().unwrap_or("an item")
        ),
        AskKind::Save => format!("{asker} asks you to save {}", ask.need.as_deref().unwrap_or("an item")),
        AskKind::Item => format!(
            "{asker} needs {}",
            ask.need.as_deref().unwrap_or("something from your vault")
        ),
    }
}

fn card(ask: &Question, session: String, client: bool, locked: bool, items: &[Item], taken: &HashSet<String>) -> VaultCard {
    let who = ask.bot_name.as_deref().unwrap_or("this project");
    let always = ask.always && ask.group.is_none();
    let need = match ask.kind {
        AskKind::Use => Need::Use,
        AskKind::Item | AskKind::Save => Need::Item,
    };
    let title = title(ask);
    let mut choices = Vec::new();
    let mut suggested = None;
    let mut add_api_key = None;
    let mut add_item = None;
    let mut save_item = None;
    let mut save_conflict = None;
    let note = if !client {
        Some(NOT_A_CLIENT.into())
    } else {
        let note = match ask.kind {
            AskKind::Use if ask.command.is_some() => {
                let items = quoted(&ask.item_names);
                choices.push(choice(
                    ChoiceAnswer::Once,
                    "Allow Once",
                    if ask.detached { format!("Lets it retry this command with {items}, this once") } else { format!("Runs this command with {items}, this once") },
                    Some(format!("Allow once: run it with {items}")),
                    None,
                ));
                if always {
                    let items = quoted(&ask.asking_names);
                    choices.push(choice(
                        ChoiceAnswer::Always,
                        "Always Allow",
                        if ask.detached { format!("Lets it retry, and lets {who} use {items} from now on without asking for them once it retries. Commands are still asked about.") } else { format!("Runs it, and lets {who} use {items} from now on without asking for them. Commands are still asked about.") },
                        Some(format!("Always allow {who} to use {items}")),
                        None,
                    ));
                }
                None
            }
            AskKind::Use => {
                let item = ask
                    .item_name
                    .as_ref()
                    .map_or_else(|| "it".into(), |name| format!("“{name}”"));
                choices.push(choice(
                    ChoiceAnswer::Once,
                    "Allow Once",
                    format!("Lets it use {item} this once"),
                    Some(format!("Allow once: let it use {item}")),
                    None,
                ));
                if always {
                    choices.push(choice(
                        ChoiceAnswer::Always,
                        "Always Allow",
                        format!("Lets {who} use {item} from now on, without asking"),
                        Some(format!("Always allow {who} to use {item}")),
                        None,
                    ));
                }
                None
            }
            AskKind::Save if locked => Some(LOCKED_TO_SAVE.into()),
            AskKind::Save => {
                if let Some(offer) = inline_offer(ask, who, taken) {
                    save_conflict = save_collision(ask, &offer.form.name, items, taken);
                    save_item = Some(offer);
                }
                // (Only an app without the fields to save it with shows this.)
                Some(NEWER_APP.into())
            }
            AskKind::Item if locked => Some(LOCKED.into()),
            AskKind::Item => {
                if let Some(offer) = inline_offer(ask, who, taken) {
                    if offer.kind == Input::ApiKey {
                        add_api_key = Some(offer.form);
                    } else {
                        add_item = Some(offer);
                    }
                }
                let mut by_site: Vec<_> = items.iter().filter(|item| item.for_agents() && ask.accepts(item)).collect();
                by_site.sort_by_cached_key(|item| {
                    let matches = ask.site.as_deref().is_some_and(|site| {
                        item.sites.iter().any(|each| {
                            each == site
                                || site.ends_with(&format!(".{each}"))
                                || each.ends_with(&format!(".{site}"))
                        })
                    });
                    (!matches, item.name.to_lowercase())
                });
                // A name takes precedence. A site alone can't distinguish two
                // accounts. Only suggest an unambiguous, exact host and kind.
                suggested = ask.want_name.as_deref()
                    .and_then(|name| by_site.iter().copied().find(|item| item.name == name))
                    .or_else(|| {
                        let site = ask.site.as_ref()?;
                        ask.want_kind.as_ref()?;
                        let mut matches = by_site.iter().copied().filter(|item| item.sites.contains(site));
                        let first = matches.next()?;
                        matches.next().is_none().then_some(first)
                    });
                for item in by_site {
                    let name = &item.name;
                    choices.push(choice(
                        ChoiceAnswer::Once,
                        "Give Once",
                        format!("Gives it “{name}” this once"),
                        Some(format!("Give {name}, this once")),
                        Some(item),
                    ));
                    if always {
                        choices.push(choice(ChoiceAnswer::Always, "Always Give",
                            format!("Gives it “{name}”, and lets {who} use it from now on, without asking"),
                            Some(format!("Always give {name}")), Some(item)));
                    }
                }
                choices.is_empty().then(|| missing_note(ask))
            }
        };
        choices.push(choice(
            ChoiceAnswer::Reject,
            if ask.kind == AskKind::Save { "Don’t Save" } else { "Don’t Allow" },
            "It goes on without it".into(),
            None,
            None,
        ));
        note
    };
    let suggested_title = suggested.map(|item| format!("Let {who} use {}?", item.name));
    let form = add_api_key.as_ref().or(add_item.as_ref().map(|offer| &offer.form));
    let asks = match ask.kind {
        AskKind::Use if ask.command.is_some() => format!("Let {who} use {} for this command?", quoted(&ask.item_names)),
        AskKind::Use => format!("Let {who} use {}?", ask.item_name.as_ref().map_or_else(|| "an item".into(), |name| format!("“{name}”"))),
        AskKind::Save => save_item.as_ref().map(|o|o.form.title.clone()).unwrap_or_else(|| title.clone()),
        AskKind::Item => suggested_title.clone().or_else(|| form.map(|form| form.title.clone())).unwrap_or_else(|| title.clone()),
    };
    // (What's typed into the form is kept or not: nothing is allowed that was there before.)
    let shown = serde_json::json!({ "title": asks, "about": "vault", "waits": !ask.posted(), "why": ask.why.as_deref().unwrap_or_default(),
        "no": if ask.kind == AskKind::Save { "Don’t Save" } else if form.is_some() { "Don’t Add" } else { "Don’t Allow" } });
    VaultCard {
        shown: serde_json::from_value(shown).ok(),
        id: ask.id.clone(),
        kind: vault_kind(),
        session,
        need,
        title,
        message: nullable(ask.why.clone()),
        command: ask.command.clone(),
        site: nullable(ask.site.clone()),
        note: nullable(note),
        posted: ask.posted().then_some(true),
        suggested_item: suggested.map(|item| item.id.clone()),
        suggested_title,
        add_api_key,
        add_item,
        save_item,
        save_conflict,
        choices,
        // (Said as the conversation's asks are read: the answers its keys give, where it is.)
        keys: None,
        of: None,
        group: ask.group.clone(),
    }
}

/// A requested name is a suggestion for a new item, never a selection or an overwrite.
fn inline_offer(ask: &Question, who: &str, taken: &HashSet<String>) -> Option<AddItem> {
    let (kind, placeholder) = match ask.want_kind.as_deref()? {
        "api-key" => (Input::ApiKey, "Paste API key"),
        "sign-in" => (Input::SignIn, "Password"),
        "ssh-key" => (Input::SshKey, "Paste SSH private key"),
        "file" => (Input::File, "Paste file contents"),
        "note" => (Input::Note, "Note"),
        _ => return None,
    };
    let name = ask.want_name.as_deref().map(|name| {
        if ask.kind == AskKind::Save { name.to_owned() } else { super::import::unique_name(name, None, taken) }
    }).unwrap_or_default();
    let need = ask.need.as_deref().unwrap_or("a Vault item");
    let mut offer = AddItem {
        kind,
        site_label: (kind == Input::SignIn && ask.site.is_none()).then(|| "Website".into()),
        username_label: (kind == Input::SignIn).then(|| "Username (optional)".into()),
        form: Form {
            name,
            title: format!("Add {need} for {who}?"),
            placeholder: placeholder.into(),
            save_as: "Save in Vault as".into(),
            rename: "Rename".into(),
            done: "Done".into(),
            only_here: super::ADD_ONLY_HERE,
            storage: if super::ADD_ONLY_HERE {
                "Goes into this computer’s Vault, never into the chat."
            } else {
                "Goes into your Vault, never into the chat."
            }.into(),
            save: "Add and Allow".into(),
            save_failed: "Kuvo couldn’t confirm the save. Check Vault before trying again.".into(),
            answer_failed: "The item is saved. Check the request in Vault to see if it still needs an answer.".into(),
        },
    };
    if ask.kind == AskKind::Save {
        let kind = ask.wanted_words()?;
        let what = ask.need.clone().unwrap_or_else(|| format!("{} {kind}", if kind.ends_with("key") { "an" } else { "a" }));
        let who = ask.bot_name.as_deref().unwrap_or("the agent");
        offer.form.title = format!("Save {what} in your Vault?");
        offer.form.save = "Save".into();
        offer.form.storage = format!("Goes into your Vault, never into the chat, and {who} can’t use it.");
        offer.form.answer_failed = format!("It’s saved in your Vault. Kuvo couldn’t let {who} know, so it may ask again.");
    }
    Some(offer)
}

/// This computer's items, and every name and ID that's taken, in lower case: those of items still
/// arriving too, and IDs because a lookup by name takes an ID first.
pub(super) fn entry_names(vault: &mut super::Vault) -> super::Result<(Vec<Item>, HashSet<String>)> {
    let items = vault.items()?;
    let mut taken = HashSet::new();
    for (id, name) in items.iter().map(|item| (item.id.as_str(), item.name.as_str())).chain(vault.listed_items()) {
        taken.insert(name.to_lowercase());
        taken.insert(id.to_lowercase());
    }
    Ok((items, taken))
}

/// What the person can do about a name that's taken: save beside it under a numbered name, or, where
/// it's an item of the very kind asked for, replace it. Neither is ever chosen for them.
pub(super) fn save_collision(ask: &Question, name: &str, items: &[Item], taken: &HashSet<String>) -> Option<SaveConflict> {
    if name.is_empty() || !taken.contains(&name.to_lowercase()) { return None; }
    let previous = items.iter().find(|item| item.name.to_lowercase() == name.to_lowercase())
        .filter(|item| item.can_replace() && ask.accepts(item));
    let copy = super::import::unique_name(name, None, taken);
    let mut notice = format!("“{name}” is taken. Keep Both saves this as “{copy}”.");
    if previous.is_some() {
        notice += " Replace deletes the old one, and nobody may use the new one yet.";
    }
    Some(SaveConflict {
        name: name.to_owned(), notice, copy,
        keep_both: "Keep Both".into(), replace_title: "Replace".into(),
        replace: previous.map(Item::replacement_id),
    })
}

/// Why a request for an item offers none here, and where to add it: the Vault's Waiting for You
/// row, whose Give… is that kind's add sheet, its name filled in, and gives it to the one that
/// asked once it's saved.
fn missing_note(ask: &Question) -> String {
    let (what, one) = ask.wanted_words().map_or(("nothing".to_owned(), "something"), |what| (format!("no {what}"), "one"));
    format!(
        "There’s {what} in this computer’s Vault to give it yet. To add {one}, open Settings › Vault and choose Give… under Waiting for You: it’s saved, then given to {}.",
        ask.bot_name.as_deref().unwrap_or("this conversation"),
    )
}

fn choice(
    answer: ChoiceAnswer,
    title: &str,
    help: String,
    spoken: Option<String>,
    item: Option<&Item>,
) -> Choice {
    Choice {
        after: None,
        answer,
        confirm: (answer == ChoiceAnswer::Always).then_some(true),
        help: Nullable::Value(help),
        item: item.map(|item| item.id.clone()),
        named: nullable(item.map(|item| item.name.clone())),
        placeholder: Nullable::Null(Null),
        spoken: nullable(spoken),
        title: title.into(),
    }
}

/// “A”, “A” and “B”, “A”, “B” and “C”.
fn quoted(names: &[String]) -> String {
    let names: Vec<_> = names.iter().map(|name| format!("“{name}”")).collect();
    match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => "items from your vault".into(),
    }
}

fn nullable(value: Option<String>) -> Nullable<String> {
    value.map_or(Nullable::Null(Null), Nullable::Value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuvo_server::{Caller, LocalOrigin, Transport};

    /// #5655: a command's card names the agent and every item, carries the whole command and its
    /// why, and offers a lasting choice only where an item itself asks.
    #[test]
    fn a_commands_card_shows_the_command_and_every_item() {
        let question = Question {
            kind: AskKind::Use,
            bot_name: Some("Runner".into()),
            item_names: vec!["OPENAI_API_KEY".into(), "Deploy notes".into()],
            asking_names: vec!["Deploy notes".into()],
            command: Some("curl -H \"Authorization: Bearer $KEY\" https://example.test".into()),
            why: Some("Deploy the release.".into()),
            always: true,
            ..Question::default()
        };
        let shown = card(&question, "ses_runner".into(), true, false, &[], &HashSet::new());
        assert_eq!(shown.title, "Runner wants to run a command with “OPENAI_API_KEY” and “Deploy notes”");
        assert_eq!(shown.command, question.command);
        assert!(matches!(&shown.message, Nullable::Value(why) if why == "Deploy the release."));
        assert_eq!(shown.choices.iter().map(|choice| choice.title.as_str()).collect::<Vec<_>>(), ["Allow Once", "Always Allow", "Don’t Allow"]);
        let help = |at: usize| match &shown.choices[at].help { Nullable::Value(help) => help.clone(), _ => String::new() };
        assert_eq!(help(0), "Runs this command with “OPENAI_API_KEY” and “Deploy notes”, this once");
        assert_eq!(help(1), "Runs it, and lets Runner use “Deploy notes” from now on without asking for them. Commands are still asked about.");
        let only_mode = card(&Question { always: false, item_names: vec!["OPENAI_API_KEY".into()], ..question.clone() }, "ses_runner".into(), true, false, &[], &HashSet::new());
        assert_eq!(only_mode.choices.len(), 2);
        assert_eq!(only_mode.title, "Runner wants to run a command with “OPENAI_API_KEY”");
    }

    #[test]
    fn only_an_unlocked_client_can_add_an_api_key_for_an_api_key_request() {
        let mut question = Question { kind: AskKind::Item, want_kind: Some("api-key".into()), ..Question::default() };
        let offers = |ask: &Question, client, locked| {
            let shown = card(ask, "ses_runner".into(), client, locked, &[], &HashSet::new());
            serde_json::to_value(shown).unwrap()["addApiKey"].is_object()
        };
        assert!(!offers(&question, false, false));
        assert!(!offers(&question, true, true));
        assert!(offers(&question, true, false));
        question.kind = AskKind::Use;
        assert!(!offers(&question, true, false));
        question.kind = AskKind::Item;
        question.want_kind = Some("ssh-key".into());
        assert!(!offers(&question, true, false));
        question.want_kind = None;
        assert!(!offers(&question, true, false));
    }

    /// #5845: a bot that asks for an API key is offered API keys only, never a website sign-in.
    /// With none, its card says so and where to add one; an item of another kind can't answer it,
    /// and the bot's call gets nothing until the person answers, once.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_request_for_an_api_key_offers_only_api_keys_and_waits_for_one() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("box");
        let account = root.path().join("account");
        let resident = Resident::new_fixture(&home, account.clone(), &account, None);
        let add = |given: serde_json::Value| {
            resident.with(|local| local.vault.add(given.as_object().unwrap().clone(), 1)).unwrap()
        };
        resident.with(|local| local.vault.make().map(drop)).unwrap();
        // (Made-up values: nothing here is a real sign-in or key.)
        let sign_ins = [
            add(serde_json::json!({"kind":"login","name":"billing.example.test","sites":["billing.example.test"],"values":{"password":"fixture-one"}})),
            add(serde_json::json!({"kind":"login","name":"social.example.test","sites":["social.example.test"],"values":{"password":"fixture-two"}})),
        ];
        add(serde_json::json!({"kind":"note","name":"Release notes","values":{"text":"fixture note"}}));

        let mut waiting = resident.session_waiting();
        let book = resident.broker.asks.clone();
        let answer = tokio::spawn(async move {
            let question = Question {
                kind: AskKind::Item,
                session: Some("ses_root".into()),
                bot: Some("bot_fixture".into()),
                bot_name: Some("Foreman".into()),
                need: Some("the fixture API key".into()),
                want_kind: Some("api-key".into()),
                want_name: Some("FIXTURE_API_KEY".into()),
                always: true,
                ..Question::default()
            };
            book.ask(question, &CancellationToken::new()).await
        });
        waiting.changed().await.unwrap();
        let id = waiting.borrow_and_update()[0].id.clone();
        let request = DispatchRequest {
            method: Method::GET,
            path: "kuvo/sessions/ses_root/asks".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http { origin: LocalOrigin::App, internal: false }),
        };
        let sessions = ["ses_root".to_owned()];
        let card = |list: Vec<VaultAsk>| list.into_iter().next().expect("the card").card;
        let offered = |card: &VaultCard| card.choices.iter().filter_map(|choice| choice.item.clone()).collect::<Vec<_>>();

        // Only sign-ins and a note: nothing to give, and where to add one.
        let shown = card(resident.session_asks(&sessions, &request).await.ok().unwrap());
        assert!(offered(&shown).is_empty(), "a sign-in or a note is never offered for an API key");
        assert_eq!(serde_json::to_value(&shown).unwrap()["addApiKey"]["name"], "FIXTURE_API_KEY");
        assert_eq!(shown.choices.iter().map(|choice| choice.title.as_str()).collect::<Vec<_>>(), ["Don’t Allow"]);
        let Nullable::Value(note) = &shown.note else { panic!("the card says why nothing's offered") };
        assert_eq!(note, "There’s no API key in this computer’s Vault to give it yet. To add one, open Settings › Vault and choose Give… under Waiting for You: it’s saved, then given to Foreman.");
        let cancel = CancellationToken::new();
        let reply = |decision, item| VaultAskReply { session: "ses_root", id: &id, decision, item, request: &request, cancel: &cancel };
        // (Ids aren't secret: a client that sends a sign-in's anyway is refused, and nothing's answered.)
        for sign_in in &sign_ins {
            let refused = resident.decide_session_ask(reply(VaultDecision::Once, Some(&sign_in.id))).await.err().expect("refused");
            assert_eq!(refused.reply().status, StatusCode::BAD_REQUEST);
        }
        assert!(!answer.is_finished());
        assert_eq!(resident.broker.asks.list()[0].id, id, "it still waits for the person");

        // An API key added: it alone is offered, and the person's answer is the bot's.
        let key = add(serde_json::json!({"kind":"key","name":"FIXTURE_API_KEY","values":{"value":"fixture-key-value"}}));
        let shown = card(resident.session_asks(&sessions, &request).await.ok().unwrap());
        assert_eq!(offered(&shown), [key.id.clone(), key.id.clone()], "Give and Always Give, of the key alone");
        assert_eq!(serde_json::to_value(&shown).unwrap()["suggestedItem"], key.id);
        assert!(matches!(shown.note, Nullable::Null(_)));
        resident.decide_session_ask(reply(VaultDecision::Once, Some(&key.id))).await.ok().expect("given");
        let mut delivered = answer.await.unwrap().ok().expect("the answer");
        assert!(delivered.decision == Decision::Once && delivered.item.as_deref() == Some(key.id.as_str()));
        delivered.acknowledge().unwrap();
        assert!(resident.decide_session_ask(reply(VaultDecision::Once, Some(&key.id))).await.is_err(), "answered once");
        assert!(resident.broker.asks.list().is_empty());
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cards_and_waiting_follow_the_live_session_ask() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("box");
        let account = root.path().join("account");
        let resident = Resident::new(
            &home,
            false,
            Default::default(),
            account.clone(),
            &account,
            None,
        );
        let mut waiting = resident.session_waiting();
        let cancel = CancellationToken::new();
        let book = resident.broker.asks.clone();
        let from_tool = cancel.clone();
        let answer = tokio::spawn(async move {
            let question = Question {
                session: Some("ses_root".into()),
                caller_session: Some("ses_child".into()),
                bot: Some("bot_fixture".into()),
                group: Some("group_fixture".into()),
                item_name: Some("Fixture item".into()),
                always: true,
                ..Question::default()
            };
            book.ask(question, &from_tool).await
        });
        waiting.changed().await.unwrap();
        let id = waiting.borrow_and_update()[0].id.clone();
        let mut request = DispatchRequest {
            method: Method::GET,
            path: "kuvo/sessions/ses_root/asks".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: Caller::Local(Transport::Http {
                origin: LocalOrigin::Direct,
                internal: false,
            }),
        };
        let sessions = ["ses_root".to_owned()];
        let denied = resident
            .session_asks(&sessions, &request)
            .await
            .ok()
            .expect("pending cards");
        assert!(denied[0].card.choices.is_empty());
        request.caller = Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            internal: false,
        });
        let list = resident
            .session_asks(&sessions, &request)
            .await
            .ok()
            .expect("pending cards");
        assert_eq!(list[0].caller.session.as_deref(), Some("ses_child"));
        assert_eq!(list[0].caller.bot.as_deref(), Some("bot_fixture"));
        assert_eq!(list[0].card.session, "ses_root");
        assert_eq!(serde_json::to_value(&list[0].card).unwrap()["kind"], "vault");
        assert_eq!(list[0].card.choices.len(), 2);
        assert_eq!(resident.open_for("ses_root")[0].0, id);
        assert_eq!(resident.open_for("ses_child")[0].0, id);
        assert!(resident.open_for("ses_sibling").is_empty());
        assert!(!resident.cancel_session_ask("ses_sibling", &id));

        let reply = |decision| VaultAskReply {
            session: "ses_root",
            id: &id,
            decision,
            item: None,
            request: &request,
            cancel: &cancel,
        };
        assert!(
            resident
                .decide_session_ask(reply(VaultDecision::Always))
                .await
                .is_err()
        );
        assert!(
            resident
                .decide_session_ask(reply(VaultDecision::Once))
                .await
                .is_ok()
        );
        let mut delivered = answer.await.unwrap().unwrap();
        assert!(!resident.cancel_session_ask("ses_child", &id));
        assert!(delivered.decision == Decision::Once);
        delivered.acknowledge().unwrap();
        waiting.changed().await.unwrap();
        assert!(waiting.borrow_and_update().is_empty());

        let book = resident.broker.asks.clone();
        let answer = tokio::spawn(async move {
            book.ask(
                Question {
                    session: Some("ses_root".into()),
                    ..Question::default()
                },
                &CancellationToken::new(),
            )
            .await
        });
        waiting.changed().await.unwrap();
        let id = waiting.borrow_and_update()[0].id.clone();
        assert!(resident.cancel_session_ask("ses_root", &id));
        waiting.changed().await.unwrap();
        assert!(waiting.borrow().is_empty());
        assert!(answer.await.unwrap().is_err(), "withdrawal is not a decision");
        assert!(resident.broker.asks.reply(&id, None, Default::default()).is_err());
    }

    #[test]
    fn numbered_suggestion_stays_available_after_ten_thousand_names() {
        let mut taken = HashSet::from(["existing".to_owned()]);
        taken.extend((2..=10_000).map(|n| format!("existing ({n})")));
        let ask = Question { kind: AskKind::Item, want_name: Some("existing".into()), want_kind: Some("api-key".into()), ..Default::default() };
        let offer = inline_offer(&ask, "Scout", &taken).unwrap();
        assert_eq!(offer.form.name, "existing (10001)");
    }
}
