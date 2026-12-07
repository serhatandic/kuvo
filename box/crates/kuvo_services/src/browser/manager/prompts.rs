//! Explicit password-manager offers in an authenticated live view.
//! Prompts belong to one connection and one document; none are broadcast.
use super::pipe::Event;
use super::{Living, Page};
use crate::vault::{Resident, Secret};
use kuvo_server::{Caller, DispatchRequest, LocalOrigin, Transport};
use serde_json::{Value, json};
use std::{io, sync::Arc, time::Duration};
use tokio::{
    sync::{OwnedSemaphorePermit, broadcast},
    time::Instant,
};
use url::Url;
use zeroize::Zeroizing;

const EXPIRES: Duration = Duration::from_secs(120);
const TIMEOUT: Duration = Duration::from_secs(2);

pub(crate) fn client(request: &DispatchRequest) -> bool {
    matches!(
        request.caller,
        Caller::Local(Transport::Http {
            origin: LocalOrigin::App,
            ..
        })
    ) || request.caller.pairing().is_some_and(|p| p.is_current())
}

fn refused() -> io::Error {
    io::Error::other("That sign-in form changed or closed. Open the page again.")
}

fn random() -> Option<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).ok()?;
    Some(hex::encode(bytes))
}

#[derive(Clone, PartialEq, Eq)]
struct Document {
    target: String,
    session: String,
    frame: String,
    loader: String,
    origin: String,
    site: String,
}
impl Document {
    async fn read(live: &Living, page: &Page) -> Option<Self> {
        let result = live
            .pipe
            .call_for("Page.getFrameTree", json!({}), Some(&page.session), TIMEOUT)
            .await
            .ok()?;
        let frame = &result["frameTree"]["frame"];
        let url = Url::parse(frame["url"].as_str()?).ok()?;
        let site = Resident::browser_site(url.as_str())?;
        let origin = url.origin().ascii_serialization();
        if origin == "null" || !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        Some(Self {
            target: page.target.clone(),
            session: page.session.clone(),
            frame: frame["id"].as_str()?.into(),
            loader: frame["loaderId"].as_str()?.into(),
            origin,
            site,
        })
    }

    async fn context(&self, live: &Living, connection: &str) -> Option<i64> {
        live.pipe
            .call_for(
                "Page.createIsolatedWorld",
                json!({
                    "frameId":self.frame, "worldName":format!("kuvo-view-{connection}")
                }),
                Some(&self.session),
                TIMEOUT,
            )
            .await
            .ok()?["executionContextId"]
            .as_i64()
    }
}

// The narrow supported form: one visible current-password field in a same-origin
// native form, with at most one explicitly identified username. No cross-origin
// iframe, registration/change-password form, or guess at ambiguous inputs.
const FIND: &str = r#"
    const visible = (e) => e.isConnected && !e.disabled && !e.readOnly
        && e.getClientRects().length > 0 && getComputedStyle(e).visibility === 'visible';
    const passwords = Array.from(document.querySelectorAll('input[type=password]')).filter(visible);
    if (passwords.length !== 1) return null;
    const password = passwords[0], form = password.form;
    if (!form || password.getAttribute('autocomplete') === 'new-password'
        || form.method.toLowerCase() !== 'post'
        || form.querySelectorAll('input[type=password]').length !== 1
        || new URL(form.action, location.href).origin !== location.origin) return null;
    const usernames = Array.from(form.querySelectorAll('input')).filter(e =>
        visible(e) && (e.autocomplete === 'username' || ['username','email','login'].includes(e.name))
        && ['text','email','tel'].includes(e.type));
    if (usernames.length > 1) return null;
    const username = usernames[0] || null;
    if (password.autocomplete !== 'current-password' && !username) return null;
"#;

/// Private DevTools evaluation. In particular, an error returned by a page
/// must never echo the expression or its arguments to the view or a log.
async fn evaluate(live: &Living, doc: &Document, context: i64, script: String) -> Option<Value> {
    let result = live
        .pipe
        .call_for(
            "Runtime.evaluate",
            json!({
                "expression":script, "contextId":context, "returnByValue":true
            }),
            Some(&doc.session),
            TIMEOUT,
        )
        .await
        .ok()?;
    if result.get("exceptionDetails").is_some() {
        return None;
    }
    result["result"].get("value").cloned()
}

struct Offer {
    id: String,
    document: Document,
    context: i64,
    choices: Vec<Value>,
    until: Instant,
}

#[derive(Default)]
pub(super) struct Prompts {
    offered_document: Option<Document>,
    manual_document: Option<Document>,
    offer: Option<Offer>,
    typing: Option<Typing>,
    save: Option<Save>,
    closed: Vec<Value>,
}

struct Typing {
    document: Document,
    context: i64,
    id: String,
    password: Zeroizing<String>,
    until: Instant,
}
struct Save {
    id: String,
    document: Document,
    username: Option<String>,
    password: Zeroizing<String>,
    until: Instant,
}
struct Submit {
    binding: String,
    context: i64,
    events: broadcast::Receiver<Event>,
    save: Save,
}

/// Holds off agent browser actions across the short user input/submit check.
pub(super) struct ManualInput {
    _turn: OwnedSemaphorePermit,
    submit: Option<Submit>,
}

impl Prompts {
    fn closed(&mut self, id: String, target: &str) {
        self.closed.push(
            json!({"method":"Kuvo.passwordPromptClosed","formatVersion":1,
            "params":{"id":id,"targetId":target}}),
        );
    }

    fn close_offer(&mut self) {
        if let Some(offer) = self.offer.take() {
            self.closed(offer.id, &offer.document.target);
        }
    }

    pub(super) fn navigating(&mut self) {
        self.close_offer();
        self.typing = None;
        self.offered_document = None;
        self.manual_document = None;
    }

    pub(super) fn close(&mut self) {
        self.navigating();
        if let Some(save) = self.save.take() {
            self.closed(save.id, &save.document.target);
        }
    }

    pub(super) fn drain_closed(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.closed)
    }

    pub(super) fn expire(&mut self) {
        if self
            .offer
            .as_ref()
            .is_some_and(|offer| offer.until <= Instant::now())
        {
            self.close_offer();
        }
        if self
            .typing
            .as_ref()
            .is_some_and(|typing| typing.until <= Instant::now())
        {
            self.typing = None;
        }
        if self
            .save
            .as_ref()
            .is_some_and(|save| save.until <= Instant::now())
        {
            if let Some(save) = self.save.take() {
                self.closed(save.id, &save.document.target);
            }
        }
    }

    pub(super) fn dismiss(&mut self, id: &str) {
        if self.offer.as_ref().is_some_and(|offer| offer.id == id) {
            self.close_offer();
        }
        if self.save.as_ref().is_some_and(|save| save.id == id) {
            if let Some(save) = self.save.take() {
                self.closed(save.id, &save.document.target);
            }
        }
    }

    /// Returns metadata for this viewer only; no password has been read.
    pub(super) async fn offer(
        &mut self,
        live: &Arc<Living>,
        page: &Page,
        connection: &str,
        resident: &Resident,
        request: &DispatchRequest,
    ) -> Option<Value> {
        self.expire();
        if !client(request) {
            return None;
        }
        let _turn = live.turn.clone().try_acquire_owned().ok()?;
        if live.tabs.lock().await.working.contains_key(&page.target) {
            return None;
        }
        let Some(doc) = Document::read(live, page).await else {
            self.close_offer();
            self.typing = None;
            self.offered_document = None;
            self.manual_document = None;
            return None;
        };
        if self.offered_document.as_ref() == Some(&doc) {
            return None;
        }
        self.close_offer();
        self.manual_document = None;
        if self
            .typing
            .as_ref()
            .is_some_and(|typing| typing.document != doc)
        {
            self.typing = None;
        }
        let context = doc.context(live, connection).await?;
        let id = random()?;
        let script = format!(
            "(() => {{ {FIND} if (location.origin !== {origin} || password.value) return null;
                globalThis.__kuvoManualOffer = {{id:{id}, form, password, username}}; return true; }})()",
            origin=json!(doc.origin), id=json!(id),
        );
        if evaluate(live, &doc, context, script).await? != true {
            return None;
        }
        self.manual_document = Some(doc.clone());
        self.offered_document = Some(doc.clone());
        let choices = resident.browser_saved_choices(&doc.origin).await.ok()?;
        if choices.is_empty() {
            return None;
        }
        let event = json!({
            "method":"Kuvo.passwordOffer",
            "params": {"targetId":doc.target,"id":id,"site":doc.site,"items":choices},
            "formatVersion":1
        });
        self.offer = Some(Offer {
            id,
            document: doc,
            context,
            choices,
            until: Instant::now() + EXPIRES,
        });
        Some(event)
    }

    /// This is the user's own sign-in, not a tool call. The only action
    /// result is success/failure; plaintext is consumed inside the CDP pipe.
    pub(super) async fn use_saved(
        &mut self,
        live: &Arc<Living>,
        page: &Page,
        resident: &Resident,
        request: &DispatchRequest,
        params: &Value,
    ) -> io::Result<()> {
        self.expire();
        if !client(request) {
            return Err(io::Error::other(
                "Only the user can choose a saved sign-in.",
            ));
        }
        let _turn = live.turn.clone().try_acquire_owned().map_err(|_| {
            io::Error::other("An agent is using the browser. Try again when it stops.")
        })?;
        if live.tabs.lock().await.working.contains_key(&page.target) {
            return Err(io::Error::other(
                "An agent is using this page. Try again when it stops.",
            ));
        }
        if !self
            .offer
            .as_ref()
            .is_some_and(|offer| params["promptId"] == offer.id)
        {
            return Err(refused());
        }
        let offer = self.offer.take().ok_or_else(refused)?;
        self.closed(offer.id.clone(), &offer.document.target);
        let id = params["itemId"].as_str().ok_or_else(refused)?;
        let changed = params["changed"].as_u64().ok_or_else(refused)?;
        if !offer
            .choices
            .iter()
            .any(|item| item["id"] == id && item["changed"] == changed)
        {
            return Err(refused());
        }
        let doc = Document::read(live, page).await.ok_or_else(refused)?;
        if doc != offer.document {
            return Err(refused());
        }
        let guard = format!(
            "{FIND} const known = globalThis.__kuvoManualOffer;
            if (location.origin !== {origin} || !known || known.id !== {id}
                || known.form !== form || known.password !== password || known.username !== username
                || password.value) return null;",
            origin = json!(doc.origin),
            id = json!(offer.id)
        );
        if evaluate(
            live,
            &doc,
            offer.context,
            format!("(() => {{ {guard} return true; }})()"),
        )
        .await
            != Some(json!(true))
        {
            return Err(refused());
        }
        let (username, password): (Option<String>, Secret) = resident
            .browser_user_login(request, &doc.origin, id, changed)
            .await
            .map_err(|error| io::Error::other(error.to_string()))?;
        let script = format!(
            "(() => {{ {guard}
            delete globalThis.__kuvoManualOffer;
            const set = (e, value) => {{
                e.setAttribute('data-kuvo-secret','');
                Object.getOwnPropertyDescriptor(HTMLInputElement.prototype,'value').set.call(e,value);
                e.dispatchEvent(new Event('input',{{bubbles:true}}));
                e.dispatchEvent(new Event('change',{{bubbles:true}}));
            }};
            if (username && {username} !== null) set(username,{username});
            const current = (() => {{ {FIND} return {{form,password,username}}; }})();
            if (!current || current.form !== form || current.password !== password || current.username !== username
                || password.value || location.origin !== {origin}) return null;
            set(password,{password}); return true; }})()",
            username=json!(username), password=json!(password.expose()), origin=json!(doc.origin),
        );
        if evaluate(live, &doc, offer.context, script).await != Some(json!(true)) {
            return Err(refused());
        }
        live.dirty(&page.target).await;
        Ok(())
    }
}

impl Prompts {
    /// Only text the user actually sent on this live input connection is ever
    /// retained. Never retrieve a password from a page (which might be filled
    /// by an agent, the browser, another viewer, or the site itself).
    pub(super) async fn before_input(
        &mut self,
        live: &Arc<Living>,
        page: &Page,
        connection: &str,
        request: &DispatchRequest,
        params: &Value,
    ) -> Option<ManualInput> {
        self.expire();
        let enter = params["kind"] == "key"
            && params["key"] == "Enter"
            && matches!(params["type"].as_str(), Some("keyDown" | "rawKeyDown"));
        let click = params["kind"] == "mouse"
            && params["type"] == "mouseReleased"
            && params["button"] == "left";
        let typed = (params["kind"] == "text"
            || (params["kind"] == "key" && params["type"] == "keyDown"))
            .then(|| params["text"].as_str())
            .flatten()
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control));
        if (!enter && !click && typed.is_none())
            || !client(request)
            || self.manual_document.is_none()
        {
            return None;
        }
        if (enter || click) && self.typing.is_none() {
            return None;
        }
        let turn = live.turn.clone().try_acquire_owned().ok()?;
        if live.tabs.lock().await.working.contains_key(&page.target) {
            self.typing = None;
            return None;
        }
        let doc = Document::read(live, page).await?;
        if self.manual_document.as_ref() != Some(&doc) {
            self.manual_document = None;
            self.typing = None;
            return None;
        }
        if !crate::browser::offers_to_save(&live.home, &doc.site) {
            self.typing = None;
            return None;
        }
        if self
            .typing
            .as_ref()
            .is_some_and(|typing| typing.document != doc)
        {
            self.typing = None;
        }
        if enter || click {
            let submit = self.prepare_submit(live, &doc, enter, params).await?;
            return Some(ManualInput {
                _turn: turn,
                submit: Some(submit),
            });
        }
        let text = typed?;
        let previous = self.typing.take();
        let (context, id, mut password, known) = if let Some(typing) = previous {
            (typing.context, typing.id, typing.password, true)
        } else {
            (
                doc.context(live, connection).await?,
                random()?,
                Zeroizing::new(String::new()),
                false,
            )
        };
        if password.len().saturating_add(text.len()) > 4096 {
            return None;
        }
        // Deliberately fail closed for edits we can't account for. A password
        // must begin empty and consist of appended characters from this viewer,
        // not existing values or selected/autofilled/programmatically set text.
        let script = format!(
            "(() => {{ {FIND}
            if (document.activeElement !== password || password.hasAttribute('data-kuvo-secret')
              || location.origin !== {origin} || password.value !== {expected}
              || password.selectionStart !== password.value.length || password.selectionEnd !== password.value.length)
                return null;
            const known = globalThis.__kuvoManualTyping;
            if ({already} && (!known || known.id !== {id} || known.form !== form || known.password !== password || known.username !== username))
                return null;
            globalThis.__kuvoManualTyping = {{id:{id}, form, password, username}}; return true; }})()",
            origin=json!(doc.origin), expected=json!(password.as_str()), already=known, id=json!(id),
        );
        if evaluate(live, &doc, context, script).await? != true {
            return None;
        }
        password.push_str(text);
        self.typing = Some(Typing {
            document: doc,
            context,
            id,
            password,
            until: Instant::now() + EXPIRES,
        });
        Some(ManualInput {
            _turn: turn,
            submit: None,
        })
    }

    async fn prepare_submit(
        &mut self,
        live: &Living,
        doc: &Document,
        enter: bool,
        params: &Value,
    ) -> Option<Submit> {
        let typing = self.typing.as_ref()?;
        let id = random()?;
        let binding = format!("kuvoManualSubmit_{id}");
        let events = live.pipe.events();
        let gesture = if enter {
            "if (document.activeElement !== password) return null;".to_owned()
        } else {
            let (x, y) = (params["x"].as_f64()?, params["y"].as_f64()?);
            format!(
                "const button = document.elementFromPoint({x},{y})?.closest('button,input[type=submit],input[type=image]'); if (!button || button.form !== form || !['submit','image'].includes(button.type) || button.disabled || new URL(button.hasAttribute('formaction') ? button.formAction : form.action,location.href).origin !== location.origin || (button.hasAttribute('formmethod') ? button.formMethod : form.method).toLowerCase() !== 'post') return null;"
            )
        };
        live.pipe
            .call_for("Runtime.enable", json!({}), Some(&doc.session), TIMEOUT)
            .await
            .ok()?;
        live.pipe
            .call_for(
                "Runtime.addBinding",
                json!({"name":binding,"executionContextId":typing.context}),
                Some(&doc.session),
                TIMEOUT,
            )
            .await
            .ok()?;
        // The listener sees only a single trusted submit event from this
        // immediate manual gesture; it passes a nonce, never form values.
        let script = format!(
            "(() => {{ {FIND}
            const known = globalThis.__kuvoManualTyping;
            if (location.origin !== {origin} || !known || known.id !== {typing_id}
                || known.form !== form || known.password !== password || known.username !== username
                || password.hasAttribute('data-kuvo-secret') || password.value !== {expected}) return null;
            {gesture}
            const notify = e => {{
                const submitter = e.submitter;
                const method = submitter?.hasAttribute('formmethod') ? submitter.formMethod : form.method;
                const action = submitter?.hasAttribute('formaction') ? submitter.formAction : form.action;
                if (e.isTrusted && e.target === form && location.origin === {origin}
                    && password.isConnected && password.type === 'password' && password.form === form
                    && password.value === {expected} && method.toLowerCase() === 'post'
                    && new URL(action,location.href).origin === location.origin)
                    globalThis[{binding}]({id});
            }};
            form.addEventListener('submit',notify,{{once:true,capture:true}});
            setTimeout(() => form.removeEventListener('submit',notify,true),500);
            return {{username:username?.value || null}}; }})()",
            origin=json!(doc.origin), typing_id=json!(typing.id), expected=json!(typing.password.as_str()),
            binding=json!(binding), id=json!(id),
        );
        let result = evaluate(live, doc, typing.context, script).await;
        let Some(result) = result.filter(Value::is_object) else {
            let _ = live
                .pipe
                .call_for(
                    "Runtime.removeBinding",
                    json!({"name":binding}),
                    Some(&doc.session),
                    TIMEOUT,
                )
                .await;
            return None;
        };
        let typing = self.typing.take()?;
        let username = result["username"]
            .as_str()
            .filter(|name| {
                !name.is_empty() && name.len() <= 512 && !name.contains(typing.password.as_str())
            })
            .map(str::to_owned);
        let save = Save {
            id,
            document: doc.clone(),
            username,
            password: typing.password,
            until: Instant::now() + EXPIRES,
        };
        Some(Submit {
            binding,
            context: typing.context,
            events,
            save,
        })
    }

    pub(super) async fn after_input(
        &mut self,
        live: &Living,
        mut input: ManualInput,
        ok: bool,
    ) -> Option<Value> {
        if !ok {
            self.typing = None;
        }
        let mut submit = input.submit.take()?;
        let observed = ok
            && tokio::time::timeout(Duration::from_millis(500), async {
                while let Ok(event) = submit.events.recv().await {
                    if event.session_id.as_deref() == Some(&submit.save.document.session)
                        && event.method == "Runtime.bindingCalled"
                        && event.params["name"] == submit.binding
                        && event.params["executionContextId"] == submit.context
                        && event.params["payload"] == submit.save.id
                    {
                        return true;
                    }
                }
                false
            })
            .await
            .unwrap_or(false);
        let _ = live
            .pipe
            .call_for(
                "Runtime.removeBinding",
                json!({"name":submit.binding}),
                Some(&submit.save.document.session),
                TIMEOUT,
            )
            .await;
        if !observed || !crate::browser::offers_to_save(&live.home, &submit.save.document.site) {
            return None;
        }
        let mut event = json!({"method":"Kuvo.passwordSaveOffer","formatVersion":1,"params":{
            "targetId":submit.save.document.target,"id":submit.save.id,
            "site":submit.save.document.site,"neverTitle":"Never for This Site"
        }});
        if let Some(username) = &submit.save.username {
            event["params"]["username"] = json!(username);
        }
        if let Some(old) = self.save.replace(submit.save) {
            self.closed(old.id, &old.document.target);
        }
        Some(event)
    }

    pub(super) async fn never_save(&mut self, live: &Living, page: &Page, params: &Value) -> io::Result<()> {
        self.expire();
        if !self.save.as_ref().is_some_and(|save| save.document.target == page.target && params["promptId"] == save.id) {
            return Err(refused());
        }
        let save = self.save.take().ok_or_else(refused)?;
        self.closed(save.id, &save.document.target);
        crate::browser::settings::never_save(&live.home, save.document.site.clone()).await
            .map_err(|_| io::Error::other("Couldn't remember this site."))
    }

    pub(super) async fn save(
        &mut self,
        live: &Living,
        page: &Page,
        resident: &Arc<Resident>,
        request: &DispatchRequest,
        params: &Value,
    ) -> io::Result<Value> {
        self.expire();
        if !client(request) {
            return Err(io::Error::other("Only the user can save a password."));
        }
        if !self.save.as_ref().is_some_and(|save| {
            save.document.target == page.target && params["promptId"] == save.id
        }) {
            return Err(refused());
        }
        let save = self.save.take().ok_or_else(refused)?;
        self.closed(save.id.clone(), &save.document.target);
        if !crate::browser::offers_to_save(&live.home, &save.document.site) {
            return Err(refused());
        }
        let given = json!({
            "name":params["name"].as_str().unwrap_or(&save.document.site),
            "kind":"login","sites":[save.document.site],"username":save.username,"signInOnly":true,
            "onlyHere":params["onlyHere"] == true,
            "values":{"password":save.password.as_str()}
        });
        let Value::Object(given) = given else {
            return Err(refused());
        };
        resident.add_from_client(request, given).await.map_err(|_| {
            io::Error::other(
                "Couldn't confirm that sign-in was saved. Check the vault before trying again.",
            )
        })
    }
}
