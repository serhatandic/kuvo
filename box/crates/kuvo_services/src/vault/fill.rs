use std::sync::Arc;

use kuvo_protocol::routes::post_kuvo_vault_fill as route;
use kuvo_server::{Access, Caller, LocalOrigin, Registry, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;
use url::Url;

use super::{
    Error, Item, Kind, Result, Secret, Values,
    activity::{Action, Entry},
    broker::Where,
    helper::millis,
    identity::Identity,
    items::one_line,
    routes::{Resident, body, typed},
};

pub(super) const NOT_CALLING: &str =
    "Only a conversation's own tool call can use the vault, and this one isn't running in it.";

pub(super) fn register(resident: &Arc<Resident>, routes: &mut Registry) {
    let resident = resident.clone();
    routes.register::<route::Spec, _, _>(Access::Any, move |call| {
        let resident = resident.clone();
        async move {
            let internal = call.extension::<crate::browser::tools::VaultBrowserFill>();
            let browser = internal.is_some()
                || matches!(
                    call.request.caller,
                    Caller::Local(Transport::Http {
                        origin: LocalOrigin::App,
                        ..
                    })
                );
            typed::<_, 200>(
                resident
                    .fill(
                        body(&call.request),
                        browser,
                        internal.is_some_and(|origin| origin.session_bound),
                        &call.cancel,
                    )
                    .await?,
            )
        }
    });
}

impl Resident {
    async fn fill(
        self: &Arc<Self>,
        given: Map<String, Value>,
        browser: bool,
        session_bound: bool,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let open = self.broker.gate.field_fill;
        let field = text(&given, "purpose") == Some("field");
        let named = given
            .get("item")
            .filter(|item| !item.is_null() && item.as_str() != Some(""));
        self.block(move |local| {
            if !browser {
                return Err(Error::refused(
                    403,
                    "Only Kuvo's browser can fill a vault value.",
                ));
            }
            if local.vault.locked() {
                return Err(local.vault.locked_error());
            }
            Ok(())
        }).await?;
        let session = text(&given, "session").unwrap_or_default();
        let tools: &[&str] = if field {
            &["browser_fill"]
        } else {
            &["browser_sign_in"]
        };
        let call = match self.broker.reader.calling(session, tools, None).await {
            Some(call) => call,
            // Some native agents publish their tool block only after the
            // call returns. This exception is for the trusted in-process page
            // call, never the public compatibility fill route.
            None if session_bound && self.broker.reader.native_running(session).await => {
                format!("{session}\0browser\0{}", super::items::new_id("fill_")?)
            }
            None => return Err(Error::refused(403, NOT_CALLING)),
        };
        if !self.broker.first_fill(call) {
            return Err(Error::refused(403, NOT_CALLING));
        }
        let caller = self.broker.reader.caller(session).await;
        let site = text(&given, "origin")
            .and_then(page_site)
            .ok_or_else(|| Error::refused(400, "Kuvo fills only on a secure page (https)."))?;
        let (why, words) = match text(&given, "why") {
            Some(why) => self.hear_why(&caller, why).await.map(|(why, words)| (Some(why), Some(words)))?,
            None => (None, None),
        };
        let place = Where {
            site: Some(site.clone()),
            why,
            words,
            program: None,
        };
        let item = self.fill_item(named.cloned(), field, &caller, &site).await?;
        if !open && (item.kind != Kind::Login || field) {
            return Err(Error::refused(
                404,
                "This vault item is not a website sign-in.",
            ));
        }
        if field && item.only_for_signing_in() {
            return Err(Error::refused(
                403,
                format!(
                    "“{}” is only for signing in: use browser_sign_in.",
                    item.name
                ),
            ));
        }
        let allowed = self
            .authorize(&item, &caller, &place, false, cancel)
            .await??;
        let said_field = text(&given, "field").map(str::to_owned);
        self.block(move |local| {
            // Consent can take minutes; do not use an item changed, removed or
            // paused while the person was answering.
            let current = local.vault.item(&item.id)?.ok_or_else(super::store::missing)?;
            if current.changed != item.changed || current.revision != item.revision || !current.offered_on(&site) {
                return Err(Error::refused(409, "This vault item changed while you were answering. Try signing in again."));
            }
            if let Some(why) = local.vault.item_paused(&item.id)?.or(local.vault.paused_for(caller.bot.as_ref().map(|bot| bot.id.as_str()), Some(&caller.root))?) {
                return Err(Error::refused(403, why));
            }
            if !matches!(allowed, super::broker::Allowed::Once)
                && (!current.usable_on(&site) || caller.grant(&current, &local.vault.grants()?, false) != Some(super::How::Own))
            {
                return Err(Error::refused(403, "The permission to use this item changed."));
            }
            let values = local.vault.values(&item.id)?;
            let values = filled(&current, values, field, said_field.as_deref())?;
            let now = millis();
            let entry = Entry::agent(Action::Used, Some(&item), &caller, &place, Some(allowed.as_str()), None, now)?;
            local.vault.note_used(&item.id, now, entry)?;
            let mut answer = json!({
                "item": { "id": item.id, "name": item.name },
                "values": values.iter().map(|(field, value)| (field.clone(), json!(value.expose()))).collect::<Map<String, Value>>(),
            });
            if let Some(username) = item.username.as_ref().filter(|username| !username.is_empty()) {
                answer["username"] = json!(username);
            }
            Ok(answer)
        }).await
    }

    /// Browser ask cards are shown to clients, never an agent's tool connection.
    pub async fn browser_client(&self, request: &kuvo_server::DispatchRequest) -> bool {
        let request = request.clone();
        self.block(move |local| local.client(&request).map(|_| ())).await.is_ok()
    }

    pub fn browser_site(host: &str) -> Option<String> {
        ask_site(host)
    }

    /// Names only (no values) for a sign-in ask on the browser's current site.
    pub async fn browser_saved_choices(&self, host: &str) -> Result<Vec<Value>> {
        let Some(site) = ask_site(host) else {
            return Ok(Vec::new());
        };
        self.block(move |local| {
            if local.vault.locked() {
                return Ok(Vec::new());
            }
            let items = local.vault.items()?;
            let mut choices = Vec::new();
            for item in items {
                if item.kind != Kind::Login || !item.offered_on(&site) || !item.fields.iter().any(|field| field == "password") || local.vault.item_paused(&item.id)?.is_some() { continue; }
                let mut choice = json!({"id":item.id,"name":item.name,"changed":item.changed});
                if let Some(username) = item.username { choice["username"] = json!(username); }
                choices.push(choice);
            }
            Ok(choices)
        }).await
    }

    /// A user's explicit choice of a saved sign-in. The returned value is
    /// delivered only to the resident's waiting browser card, never to a route
    /// response or an agent. The site comes from the pending card, not its answer.
    pub async fn browser_saved_login(
        &self,
        request: &kuvo_server::DispatchRequest,
        host: &str,
        id: &str,
        changed: u64,
        session: &str,
    ) -> Result<Value> {
        let site = ask_site(host)
            .ok_or_else(|| Error::refused(400, "Kuvo fills only on a secure page (https)."))?;
        let caller = self.broker.reader.caller(session).await;
        let (request, id) = (request.clone(), id.to_owned());
        self.block(move |local| {
            let by = local.client(&request)?;
            let item = local
                .vault
                .item(&id)?
                .filter(|item| item.kind == Kind::Login && item.changed == changed)
                .ok_or_else(|| Error::refused(409, "That saved sign-in changed. Pick it again."))?;
            if !item.offered_on(&site) {
                return Err(Error::refused(
                    403,
                    "That sign-in isn't saved for this site.",
                ));
            }
            if let Some(why) = local.vault.item_paused(&item.id)?.or(local.vault.paused_for(
                caller.bot.as_ref().map(|bot| bot.id.as_str()),
                Some(&caller.root),
            )?) {
                return Err(Error::refused(403, why));
            }
            let values = local.vault.values(&item.id)?;
            let password = values
                .get("password")
                .ok_or_else(|| Error::refused(404, "That sign-in has no saved password."))?;
            let now = millis();
            let entry = Entry::agent(
                Action::Used,
                Some(&item),
                &caller,
                &Where {
                    site: Some(site),
                    ..Where::default()
                },
                Some("once"),
                Some(&by),
                now,
            )?;
            local.vault.note_used(&item.id, now, entry)?;
            Ok(json!({"type":"signIn","username": item.username, "password": password.expose()}))
        }).await
    }

    /// The user's own explicit fill from the authenticated live browser view.
    /// This is not agent authority; the site, item version and item pause still
    /// apply. No route or tool returns the resulting Secret.
    pub(crate) async fn browser_user_login(
        &self,
        request: &kuvo_server::DispatchRequest,
        origin: &str,
        id: &str,
        changed: u64,
    ) -> Result<(Option<String>, Secret)> {
        let site = ask_site(origin)
            .ok_or_else(|| Error::refused(400, "Kuvo fills only on a secure page (https)."))?;
        if !crate::browser::manager::is_manual_view_client(request) {
            return Err(Error::refused(403, "Only the user can choose a saved sign-in."));
        }
        let (request, id) = (request.clone(), id.to_owned());
        self.block(move |local| {
            let id = id.as_str();
            let by = local.client(&request)?;
            let item = local.vault.item(id)?
                .filter(|item| item.kind == Kind::Login && item.changed == changed)
                .ok_or_else(|| Error::refused(409, "That saved sign-in changed. Pick it again."))?;
            if !item.offered_on(&site) {
                return Err(Error::refused(403, "That sign-in isn't saved for this site."));
            }
            if let Some(why) = local.vault.item_paused(id)? {
                return Err(Error::refused(403, why));
            }
            let password = local.vault.values(id)?.remove("password")
                .ok_or_else(|| Error::refused(404, "That sign-in has no saved password."))?;
            let now = millis();
            let entry = Entry::agent(Action::Used, Some(&item), &Identity::default(),
                &Where { site: Some(site), ..Where::default() },
                Some("user"), Some(&by), now)?;
            local.vault.note_used(id, now, entry)?;
            Ok((item.username, password))
        }).await
    }

    async fn fill_item(
        &self,
        named: Option<Value>,
        field: bool,
        caller: &Identity,
        site: &str,
    ) -> Result<Item> {
        let (caller_, site_) = (caller.clone(), site.to_owned());
        self.on_lane(move |resident| resident.with(|local| {
            let (caller, site) = (&caller_, site_.as_str());
            if let Some(named) = named {
                let name = named.as_str().unwrap_or_default();
                let item = local.vault.named(name)?
                    .ok_or_else(|| Error::refused(404, format!("There's no item “{}” in the vault.", one_line(name, 80))))?;
                if !item.usable_on(site) && (field || !item.needs_port_approval(site)) {
                    let why = format!("It tried to use “{}” on {site}, which isn't one of its sites.", item.name);
                    let who = caller.bot.as_ref().map(|bot| bot.id.as_str()).unwrap_or(&caller.root);
                    let place = Where { site: Some(site.to_owned()), ..Where::default() };
                    let entry = Entry::agent(Action::Refused, Some(&item), caller, &place, Some("wrong site"), None, millis())?;
                    if !who.is_empty() {
                        local.vault.set_paused(true, Some(who), &why, entry)?;
                    } else {
                        local.activity.note(entry)?;
                    }
                    let say = if who.is_empty() { String::new() } else {
                        format!(" The user has been told, and this {}'s use of the vault is paused until they look.",
                            if caller.bot.is_some() { "bot" } else { "conversation" })
                    };
                    return Err(Error::refused(403, format!("{why} Kuvo only fills it on {}.{say}", item.sites.join(", "))));
                }
                return Ok(item);
            }
            if field { return Err(Error::refused(400, "Name the item to fill from.")); }
            let grants = local.vault.grants()?;
            let items = local.vault.items()?;
            // An older host-only login is a fallback, never a second match
            // alongside one already saved for this port.
            for matches in [Item::usable_on as fn(&Item, &str) -> bool, Item::needs_port_approval] {
                let mut choices = items.iter().filter(|item| {
                    item.kind == Kind::Login && matches(item, site)
                        && (caller.grant(item, &grants, true).is_some() || resident.broker.has_once(caller, item, false))
                });
                if let Some(item) = choices.next() {
                    if choices.next().is_some() { return Err(Error::refused(404, "More than one sign-in fits this site.")); }
                    return Ok(item.clone());
                }
            }
            Err(Error::refused(404, "No sign-in in the vault is yours to use on this site."))
        })).await
    }
}

pub(crate) fn ask_site(origin: &str) -> Option<String> {
    // Live cards carry the browser's actual origin, not an inferred HTTPS host.
    page_site(origin)
}

fn page_site(text: &str) -> Option<String> {
    let page = Url::parse(text.trim()).ok()?;
    let host = page.host_str()?;
    if page.scheme() != "https" && (page.scheme() != "http" || host != "localhost") {
        return None;
    }
    super::site_of(page.as_str())
}

fn filled(item: &Item, mut values: Values, field: bool, named: Option<&str>) -> Result<Values> {
    if item.fields.iter().any(|field| field == "private_key") { return Err(Error::refused(403, "Use SSH keys through Kuvo’s SSH agent, not by filling a page.")); }
    if !field {
        if item.kind != Kind::Login {
            return Err(Error::refused(
                400,
                format!(
                    "“{}” isn't a sign-in: fill one of its fields with browser_fill.",
                    item.name
                ),
            ));
        }
        values.retain(|field, _| field == "password");
        return Ok(values);
    }
    let field = match named.filter(|name| !name.is_empty()) {
        Some(name) => name.trim().to_lowercase(),
        None if item.kind == Kind::Login => "password".into(),
        None if item.fields.len() == 1 => item.fields[0].clone(),
        None => String::new(),
    };
    if field == "username"
        && let Some(username) = item.username.as_ref().filter(|name| !name.is_empty())
    {
        return Ok([(field, Secret::new(username.clone()))].into());
    }
    if !field.is_empty()
        && let Some(value) = values.remove(&field)
    {
        return Ok([(field, value)].into());
    }
    let fields: Vec<_> = std::iter::once("username")
        .chain(item.fields.iter().map(String::as_str))
        .filter(|field| *field != "username" || item.username.is_some())
        .collect();
    Err(Error::refused(
        400,
        format!(
            "Say which of “{}”'s fields to fill: {}.",
            item.name,
            fields.join(", ")
        ),
    ))
}

pub(super) fn text<'a>(given: &'a Map<String, Value>, field: &str) -> Option<&'a str> {
    given.get(field).and_then(Value::as_str)
}

impl super::Resident {
    /// Which of `names` the vault has an item called (any case): what a bot brought over from
    /// another app still needs ticks off as its key is added. None while the vault is locked.
    pub async fn named_items(&self, names: Vec<String>) -> Result<std::collections::BTreeSet<String>> {
        self.block(move |local| {
            if local.vault.locked() {
                return Ok(Default::default());
            }
            let items = local.vault.items()?;
            Ok(names
                .into_iter()
                .filter(|name| items.iter().any(|item| item.name.eq_ignore_ascii_case(name)))
                .collect())
        })
        .await
    }
}

#[test]
fn saved_and_live_sign_ins_agree_on_the_port() {
    let given = json!({"kind":"login","name":"Example","sites":["https://example.org:8443/login"]});
    let saved = Item::new(given.as_object().unwrap(), &[], 1).unwrap();
    assert!(saved.usable_on("example.org:8443"));
    assert!(saved.usable_on("www.example.org:8443"));
    assert!(!saved.usable_on("example.org"));
    assert!(!saved.usable_on("example.org:8444"));
    for (url, expected) in [
        ("https://example.org:8443/login", "example.org:8443"),
        ("https://example.org:443/login", "example.org"),
        ("http://localhost:8080", "localhost:8080"),
    ] {
        assert_eq!(Resident::browser_site(url).as_deref(), Some(expected));
        assert_eq!(super::site_of(url).as_deref(), Some(expected));
        assert_eq!(super::site_of(expected).as_deref(), Some(expected));
    }
}
