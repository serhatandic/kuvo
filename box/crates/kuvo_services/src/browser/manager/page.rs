//! The browser tools use the shared scripts in an isolated DevTools world.
//! The model names numbered elements, never arbitrary script or DevTools calls.
use super::{
    Browser, Living, Page, Target,
    access::{self, Access},
    view::Resize,
};
use crate::browser::tools::{ToolServer, text};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{
    sync::OwnedSemaphorePermit,
    time::{Instant, sleep},
};
use tokio_util::sync::CancellationToken;
use url::Url;
#[path = "page_tools.rs"]
mod tools;
use tools::*;
#[path = "page_sign_in.rs"]
mod sign_in;
use sign_in::*;
#[path = "code.rs"]
mod code;
pub(super) use code::Codes;
use code::Typed;

fn bad(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}
fn words(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .or_else(|| value.as_f64().filter(|n| n.is_finite()).map(|n| n as i64))
        .or_else(|| value.as_str()?.parse().ok())
}
fn empty(url: &str) -> bool {
    url.is_empty() || url == "about:blank"
}
pub(super) use kuvo_protocol::browser::host_of;
// Keep the same origin, including the port, through the final check in the field's document.
fn fill_site(address: &str) -> Option<String> {
    let url = Url::parse(address).ok()?;
    if url.scheme() == "file" {
        return host_of(address);
    }
    let origin = url.origin().ascii_serialization();
    (origin != "null").then(|| origin.strip_prefix("https://").unwrap_or(&origin).to_owned())
}

fn site_of(host: &str) -> &str {
    if host == "a file on this machine" {
        "a file on this Mac"
    } else {
        host
    }
}
fn fresh() -> String {
    let mut bytes = [0; 16];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}
fn home() -> PathBuf {
    kuvo_os::platform::Account::current()
        .and_then(|a| {
            a.home_folder(
                kuvo_os::platform::Platform::current(),
                &std::env::vars_os().collect(),
            )
        })
        .unwrap_or_default()
}
fn expand(input: &str) -> PathBuf {
    if let Some(path) = input.strip_prefix("~/") {
        home().join(path)
    } else {
        PathBuf::from(input)
    }
}
pub(super) fn outside_note(file: &str) -> String {
    format!(
        "Not opened: {file} is outside this conversation's folder, and this session asks before reading files elsewhere. Ask the user first; if they agree, copy it into the folder (a command, which asks them) and open it there."
    )
}
impl Living {
    pub(super) fn destination(&self, input: &str) -> Option<String> {
        let input = input.trim();
        if input.is_empty() {
            return None;
        }
        if let Ok(url) = Url::parse(input)
            && matches!(url.scheme(), "http" | "https" | "file" | "about")
        {
            return Some(url.to_string());
        }
        if input.starts_with('/') || input.starts_with("~/") {
            return Url::from_file_path(expand(input))
                .ok()
                .map(|url| url.to_string());
        }
        if !input.contains(' ')
            && (input.contains('.') || input.starts_with("localhost") || input.contains(':'))
        {
            let scheme = if input.starts_with("localhost") || input.starts_with("127.") {
                "http"
            } else {
                "https"
            };
            // Match the address Chrome commits, including a bare host's trailing slash.
            return Url::parse(&format!("{scheme}://{input}"))
                .ok()
                .map(|url| url.to_string());
        }
        let engine = super::super::settings::search_engine(&self.home);
        let chosen = self
            .config
            .search_engines
            .iter()
            .find(|e| engine == Some(&*e.id))
            .map(|e| e.url.clone())
            .or_else(|| std::env::var("KUVO_SEARCH").ok())
            .unwrap_or_else(|| "https://www.google.com/search?q=%s".into());
        let encoded =
            percent_encoding::utf8_percent_encode(input, percent_encoding::NON_ALPHANUMERIC)
                .to_string();
        Some(chosen.replace("%s", &encoded))
    }
    pub(super) async fn address(&self, p: &Page) -> String {
        self.pipe
            .call("Target.getTargetInfo", json!({"targetId":p.target}), None)
            .await
            .ok()
            .and_then(|v| v["targetInfo"]["url"].as_str().map(str::to_owned))
            .unwrap_or_default()
    }
    pub(super) async fn evaluate(
        &self,
        p: &Page,
        expr: &str,
        world: bool,
        by_value: bool,
    ) -> io::Result<Value> {
        let mut params = json!({"expression":expr,"awaitPromise":true,"returnByValue":by_value,"userGesture":true});
        if world {
            let tree = self
                .pipe
                .call("Page.getFrameTree", json!({}), Some(&p.session))
                .await?;
            let frame = tree["frameTree"]["frame"]["id"]
                .as_str()
                .ok_or_else(|| bad("The page has no document."))?;
            let context = self
                .pipe
                .call(
                    "Page.createIsolatedWorld",
                    json!({"frameId":frame,"worldName":"kuvo-agent"}),
                    Some(&p.session),
                )
                .await?;
            params["contextId"] = context["executionContextId"].clone();
        }
        let result = self
            .pipe
            .call("Runtime.evaluate", params, Some(&p.session))
            .await?;
        if let Some(error) = result.get("exceptionDetails") {
            return Err(bad(error["exception"]["description"]
                .as_str()
                .or_else(|| error["text"].as_str())
                .unwrap_or("The page refused that.")));
        }
        Ok(if by_value {
            result["result"]["value"].clone()
        } else {
            result["result"].clone()
        })
    }
    pub(super) async fn settle(&self, p: &Page, navigated: bool) {
        if navigated {
            sleep(Duration::from_millis(250)).await;
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut readable = None;
        while Instant::now() < deadline {
            let state = self
                .evaluate(p, "document.readyState", false, true)
                .await
                .unwrap_or_default();
            if state == "complete" {
                break;
            }
            if state == "interactive" {
                if readable.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(2) {
                    break;
                }
            } else {
                readable = None;
            }
            // A page that closed itself has nothing to wait for.
            if !self.tabs.lock().await.open(&p.target) {
                break;
            }
            sleep(Duration::from_millis(150)).await;
        }
        sleep(Duration::from_millis(if navigated { 500 } else { 350 })).await;
        self.navigation_state(p).await;
    }
    pub(super) async fn go(&self, p: &Page, input: &str) -> io::Result<Value> {
        let target = self
            .destination(input)
            .ok_or_else(|| bad(format!("Not an address or search: {input}")))?;
        self.navigate(p, &target).await
    }

    // Restoring an agent tab isn't a new turn. Leave it blank if the address
    // now needs permission. Apply the same check to its redirects.
    pub(super) async fn restore_agent_page(self: &Arc<Self>, p: &Page, id: &str, url: &str) {
        let Ok(mut rights) = Access::for_session(
            &self.home, &self.engine, &self.secret_places, Some(id), &self.pipe.stopping(),
        ).await else { return };
        rights.restoring = true;
        if rights.outside(url).is_some() || rights.open(url).await.is_err() { return; }
        let mut guard = Guard::new(self.clone(), p, rights);
        if guard.enable().await.is_ok() {
            let _ = self.navigate(p, url).await;
        }
        guard.close().await;
    }

    pub(super) async fn navigate(&self, p: &Page, target: &str) -> io::Result<Value> {
        self.tabs.lock().await.restore_urls.insert(p.target.clone(), target.to_owned());
        self.pipe
            .call("Page.navigate", json!({"url":target}), Some(&p.session))
            .await
    }
}
struct Guard {
    live: Arc<Living>,
    session: String,
    enabled: bool,
    documents: bool,
    owner: Arc<std::sync::OnceLock<String>>,
}
impl Guard {
    fn new(live: Arc<Living>, p: &Page, rules: Access) -> Self {
        let owner = rules.refused.clone();
        let documents = rules.resources.holds("webfetch");
        let enabled = !rules.anywhere() || rules.checks_addresses();
        if enabled {
            live.file_rules
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(p.session.clone(), (p.target.clone(), rules));
        }
        Self {
            live,
            session: p.session.clone(),
            enabled,
            documents,
            owner,
        }
    }
    /// (Every page's `file://` requests are already held for a look, from when it's attached:
    /// this conversation's rules now apply to them too.)
    async fn enable(&self) -> io::Result<()> {
        if self.documents {
            self.live.hold_documents(&self.session).await?;
        }
        Ok(())
    }
    /// A popup may be attached before the click knows it opened. Remove
    /// every session belonging to this step, even if the tool was cancelled.
    fn release(&mut self) -> Vec<String> {
        if !std::mem::take(&mut self.enabled) { return Vec::new(); }
        let mut active = self.live.file_rules.lock().unwrap_or_else(|e| e.into_inner());
        let mut sessions = Vec::new();
        active.retain(|id, (_, rules)| {
            if !Arc::ptr_eq(&self.owner, &rules.refused) { return true; }
            sessions.push(id.clone());
            false
        });
        sessions
    }
    async fn close(&mut self) {
        for session in self.release() {
            if self.documents && !self.live.preview_rules.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&session) {
                let _ = self.live.hold_files(&session, None).await;
            }
        }
    }
}
impl Drop for Guard {
    fn drop(&mut self) { self.release(); }
}
struct Context<'a> {
    live: &'a Arc<Living>,
    p: Page,
    caller: Option<&'a str>,
    session_bound: bool,
    rights: Access,
    permit: Option<OwnedSemaphorePermit>,
    guard: Option<Guard>,
    accept_dialog: bool,
    cancel: &'a CancellationToken,
    /// A card's wait ended without its answer (the person wrote, or a Vault request is still open):
    /// the call is over, with nothing of a page in its answer.
    left: bool,
}
impl Drop for Context<'_> {
    fn drop(&mut self) {
        if let Some(mut guard) = self.guard.take() {
            let permit = self.permit.take();
            let live = self.live.clone();
            let target = self.p.target.clone();
            tokio::spawn(async move {
                guard.close().await;
                let _ = live.resize(&target, Resize::EndAction).await;
                live.fit_due(&target).await;
                live.tell(
                    "Kuvo.status",
                    json!({"working":false,"pages":[],"workers":[]}),
                );
                live.publish().await;
                drop(permit);
            });
        }
    }
}
impl<'a> Context<'a> {
    async fn start(
        live: &'a Arc<Living>,
        p: Page,
        caller: Option<&'a str>,
        session_bound: bool,
        rights: Access,
        permit: OwnedSemaphorePermit,
        accept_dialog: bool,
        cancel: &'a CancellationToken,
    ) -> io::Result<Self> {
        let mut ctx = Self {
            live,
            p,
            caller,
            session_bound,
            rights,
            permit: Some(permit),
            guard: None,
            accept_dialog,
            cancel,
            left: false,
        };
        ctx.engage().await?;
        Ok(ctx)
    }
    async fn engage(&mut self) -> io::Result<()> {
        self.guard = Some(Guard::new(self.live.clone(), &self.p, self.rights.clone()));
        self.guard.as_ref().expect("file guard").enable().await?;
        let change = Resize::StartAction {
            accept_dialog: self.accept_dialog,
        };
        self.live.resize(&self.p.target, change).await?;
        self.live.tell("Kuvo.status",json!({"working":true,"pages":[self.p.target],"workers":[{"targetId":self.p.target,"session":self.caller}]}));
        self.live.publish().await;
        Ok(())
    }
    async fn disengage(&mut self) {
        if let Some(guard) = self.guard.as_mut() {
            guard.close().await;
        }
        let _ = self.live.resize(&self.p.target, Resize::EndAction).await;
        self.live.fit_due(&self.p.target).await;
        self.guard.take();
        // The step may have changed the page's title with no navigation.
        self.live.learn_title(&self.p.target).await;
        self.live.tell(
            "Kuvo.status",
            json!({"working":false,"pages":[],"workers":[]}),
        );
        self.live.publish().await;
        self.live.dirty(&self.p.target);
    }
    /// Lets the page settle after a step in it. A page the step closed (a sign-in window's last
    /// button) leaves the agent on the tab it goes on in, as its next step would.
    async fn settle(&mut self, navigated: bool) -> io::Result<()> {
        self.live.settle(&self.p, navigated).await;
        if self.left_closed().await? {
            self.live.settle(&self.p, false).await;
        }
        Ok(())
    }
    /// Whether the page had closed, and the agent is on another now.
    async fn left_closed(&mut self) -> io::Result<bool> {
        if self
            .live
            .refresh_targets()
            .await?
            .iter()
            .any(|t| t.target_id == self.p.target)
        {
            return Ok(false);
        }
        self.disengage().await;
        self.p = self.live.choose(self.caller, &self.rights, &mut self.permit).await?;
        self.engage().await?;
        Ok(true)
    }
    async fn pause(&mut self) {
        self.disengage().await;
        self.permit.take();
    }
    async fn resume(&mut self) -> io::Result<()> {
        self.permit = Some(
            self.live
                .turn
                .clone()
                .acquire_owned()
                .await
                .map_err(io::Error::other)?,
        );
        self.live.refresh_targets().await?;
        let tabs = self.live.tabs.lock().await;
        if !tabs.targets.iter().any(|t| t.target_id == self.p.target) {
            return Err(bad("The page was closed while the user answered."));
        }
        if tabs.held.contains_key(&self.p.target) {
            return Err(bad("The user took the page over and still has it."));
        }
        drop(tabs);
        self.p = self.live.use_page(&self.p.target, self.caller).await?;
        self.engage().await
    }
    async fn script_args(&self, mut args: Value) -> Value {
        if let Some(caller) = self.caller {
            let id = self
                .live
                .tabs
                .lock()
                .await
                .snapshots
                .get(caller)
                .cloned()
                .unwrap_or_else(|| "none".into());
            args["kuvoSnapshot"] = json!(id);
        }
        args
    }
    async fn script_value(&self, body: &str, args: Value, value: bool) -> io::Result<Value> {
        let args = self.script_args(args).await;
        let names = args
            .as_object()
            .map(|o| o.keys().map(String::as_str).collect::<Vec<_>>().join(","))
            .unwrap_or_default();
        self.live
            .evaluate(
                &self.p,
                &format!("(async function({{{names}}}) {{\n{body}\n}})({args})"),
                true,
                value,
            )
            .await
    }
    async fn run(&self, body: &str, args: Value) -> io::Result<String> {
        let value = self.script_value(body, args, true).await?;
        Ok(value.as_str().unwrap_or("ok").into())
    }
    async fn action(&self, name: &str, args: Value) -> io::Result<String> {
        let body = format!(
            "{}\n{}",
            self.live.config.script("find"),
            self.live.config.script(name)
        );
        self.run(&body, args).await
    }
    async fn snapshot(&self) -> String {
        let address = self.live.address(&self.p).await;
        if empty(&address) {
            return "The browser is empty. Use browser_navigate to open a page.".into();
        }
        if let Some(file) = self.rights.outside(&address) {
            return self.rights.refusal(&file);
        }
        let handlers = self
            .live
            .evaluate(
                &self.p,
                &format!(
                    "(function(){{\n{}\n}})()",
                    self.live.config.script("handlers")
                ),
                false,
                true,
            )
            .await
            .unwrap_or_default();
        let id = fresh();
        let args = json!({"kuvoSnapshot":id,"kuvoHandlers":if handlers.is_array(){handlers}else{json!([])}});
        let expression = format!(
            "(async function({{kuvoSnapshot,kuvoHandlers}}){{\n{}\n{}\n}})({args})",
            self.live.config.script("hideCode"),
            self.live.config.script("snapshot")
        );
        let Ok(result) = self.live.evaluate(&self.p, &expression, true, true).await else {
            return format!("Couldn't read the page at {address}.");
        };
        if let Some(caller) = self.caller {
            self.live
                .tabs
                .lock()
                .await
                .snapshots
                .insert(caller.into(), id);
        }
        let below = result["below"].as_i64().unwrap_or(0);
        let above = result["above"].as_i64().unwrap_or(0);
        let body = words(&result["text"]);
        let body = if body.is_empty() { "(no visible content)" } else { body };
        let passkey = self
            .live
            .tabs
            .lock()
            .await
            .passkeys
            .get(&self.p.target)
            .is_some_and(|host| Some(host) == host_of(words(&result["url"])).as_ref());
        format!(
            "Page: {}\nURL: {}\nScroll: {above} px above, {below} px below{}\n{}Interactive elements are numbered like [3]; use the number with browser_click, browser_type and browser_select.\n\n{body}",
            words(&result["title"]),
            words(&result["url"]),
            if below > 1200 {
                " (browser_text reads all of it at once)"
            } else {
                ""
            },
            if passkey {
                format!("{}\n", super::passkeys::NOTE)
            } else {
                String::new()
            }
        )
    }
    async fn point(&self, index: i64, action: &str) -> Option<Value> {
        let value = self.action("rect", json!({"index":index})).await.ok()?;
        let rect = serde_json::from_str::<Value>(&value).ok()?;
        self.live.tell(
            "Kuvo.pointer",
            json!({"targetId":self.p.target,"action":action,"rect":rect}),
        );
        sleep(Duration::from_millis(150)).await;
        Some(rect)
    }
    async fn checked(&self, index: i64, wanted: &str) -> io::Result<Option<String>> {
        let kind = self.action("fieldKind", json!({"index":index})).await?;
        Ok(if kind == "missing" {
            Some(format!(
                "There's no element [{index}] on the page now. Take a fresh browser_snapshot."
            ))
        } else if wanted == "password" && kind != "password" {
            Some(format!(
                "[{index}] isn't a password field: a password only goes into one."
            ))
        } else if wanted == "text" && kind != "text" {
            Some(format!("[{index}] isn't a field for a username or email."))
        } else if wanted == "code" && !matches!(kind.as_str(), "text" | "password") {
            Some(format!("[{index}] isn't a field to type a code into."))
        } else {
            None
        })
    }
    async fn fill(&self, index: i64, value: &str, wanted: &str, host: &str) -> io::Result<String> {
        let result = self.action(
            "fill",
            json!({"index":index,"value":value,"wanted":wanted,"site":site_of(host)}),
        )
        .await
        .map_err(|_| bad("The browser couldn't fill the field."))?;
        // Do not echo page/CDP messages from an operation containing a secret.
        Ok(if result == "ok" { result } else { "The page or field changed: nothing was filled. Take a fresh browser_snapshot and try again.".into() })
    }
    /// The page's words, without what the user gave through Kuvo.
    async fn words(&self) -> io::Result<String> {
        self.run(&self.hiding_code("text"), json!({})).await
    }
    /// Script `name` once a code typed here is marked as secret, wherever the page shows it now.
    fn hiding_code(&self, name: &str) -> String {
        format!("{}\n{}", self.live.config.script("hideCode"), self.live.config.script(name))
    }
    /// Its arguments before a picture, for the next pages of the origin a code was typed into. (Read
    /// in a world of Kuvo's own, but the marks are in the page: only one that had the code gets them.)
    async fn codes(&self) -> Value {
        let site = fill_site(&self.live.address(&self.p).await).unwrap_or_default();
        json!({"codes":self.live.codes.typed(&site),"codesSite":site_of(&site)})
    }
    async fn same_page(&self, host: &str, fields: &[(i64, &str)]) -> io::Result<Option<String>> {
        if fill_site(&self.live.address(&self.p).await).as_deref() != Some(host) {
            return Ok(Some(format!(
                "The page left {host} while the user answered. Nothing was filled: take a fresh browser_snapshot, and try again if it's still needed."
            )));
        }
        for (index, wanted) in fields {
            if let Some(problem) = self.checked(*index, wanted).await? {
                return Ok(Some(format!(
                    "The page changed while the user answered: {problem} Nothing was filled: take a fresh browser_snapshot, and try again if it's still needed."
                )));
            }
        }
        Ok(None)
    }
    async fn ask_user(&mut self, mut params: Value) -> io::Result<Value> {
        let finder = self.live.engine.work_engine();
        let conversation = match self.caller {
            Some(caller) => finder.session_data(caller).await.ok(),
            None => None,
        };
        if params["kind"] == "signIn" && conversation.is_none() {
            return Err(io::Error::other("Kuvo couldn’t show a sign-in card. Open the conversation and try again."));
        }
        if conversation.is_some_and(|data| data["metadata"]["kuvo"]["autopilot"] == true)
        {
            return Ok(json!({"type":"autopilot"}));
        }
        params["targetId"] = json!(self.p.target);
        if let Some(caller) = self.caller {
            params["session"] = json!(caller);
            params["root"] = json!(self.rights.resources.root());
        }
        self.pause().await;
        let answer = self.live.asks.ask(params, self.cancel).await;
        // (The agent reads what they wrote now: the page can be another's, or gone.)
        if answer["type"] == "wrote" {
            self.left = true;
            return Ok(answer);
        }
        self.resume().await?;
        Ok(answer)
    }
    async fn vault(
        &mut self,
        server: &ToolServer,
        mut body: Value,
    ) -> io::Result<Option<(u16, Value)>> {
        body["session"] = json!(self.caller);
        self.pause().await;
        let answer = server
            .vault_fill(body, self.session_bound, self.cancel.clone())
            .await;
        if let Some((409, said)) = &answer && crate::vault::asked_and_open(words(&said["message"])) {
            self.left = true;
            return Ok(answer);
        }
        self.resume().await?;
        Ok(answer)
    }
    async fn notes(&self) -> String {
        let mut tabs = self.live.tabs.lock().await;
        let mut notes = tabs.notes.remove(&self.p.target).unwrap_or_default();
        if let Some(caller) = self.caller {
            notes.extend(tabs.download_notes.remove(caller).unwrap_or_default());
        }
        if notes.is_empty() {
            String::new()
        } else {
            format!("{}\n\n", notes.join("\n"))
        }
    }
}
/// What a call is told whose card what the person wrote took back.
const WROTE: &str = "The user wrote to you instead of answering, so the card is gone: nothing was done or given. Read what they wrote before you go on, and ask again only if it's still needed. If you're a subagent, it went to the agent that started you: stop here and tell it.";
fn no_answer(answer: &Value, what: &str) -> String {
    match words(&answer["type"]){"autopilot"=>"This is on Autopilot: nothing was put to the user, and nothing was chosen for you. If only the user can do it, don't do it or ask again: leave that step undone, carry on with everything else, and list what's left for them in your final reply.".into(),"nobody"=>"No one has Kuvo open to answer now. Carry on with what you can without it, and say in your reply what you need; if you work on your own (a bot), schedule a wake-up to try again later.".into(),"timedOut"=>"The user didn't answer in time. Carry on with what you can without it, and say in your reply what you need; if you work on your own (a bot), schedule a wake-up to try again later.".into(),"wrote"=>WROTE.into(),"lost"=>"The connection to the browser closed while the user was answering. Try again.".into(),_=>format!("The user didn't {what}. Ask them in the chat how to go on.")}
}
fn describe(target: &Target, rights: &Access) -> String {
    if empty(&target.url) {
        "New tab — empty".into()
    } else if rights.held(&target.url) {
        kuvo_agents::permissions::NOT_ALLOWED.into()
    } else if let Some(file) = rights.outside(&target.url) {
        if rights.is_secret(&file) { "One of Kuvo’s own private files, not opened".into() } else { "A file outside this conversation's folder".into() }
    } else {
        format!(
            "{} — {}",
            if target.title.is_empty() {
                "(untitled)"
            } else {
                &target.title
            },
            target.url
        )
    }
}
async fn tab_list(live: &Living, rights: &Access, caller: Option<&str>) -> io::Result<String> {
    live.refresh_targets().await?;
    live.publish().await;
    let state = live.tabs.lock().await;
    // Preserve the computer's tab numbers so a hidden tab cannot shift
    // the number the user points to. Filter before reading titles or URLs.
    let mut listed = Vec::new();
    for (i, target) in state.targets.iter().enumerate() {
        let id = &target.target_id;
        if !state.available_to(id, caller) || state.held.contains_key(id) {
            continue;
        }
        let personal = state.panel_tabs.contains_key(id);
        let active = state.active.as_ref() == Some(id);
        listed.push(format!(
            "[{}] {}{}{}",
            i + 1,
            describe(target, rights),
            if personal { " (user’s tab)" } else { "" },
            if active { " (in use)" } else { "" },
        ));
    }
    if listed.is_empty() {
        return Ok("No tabs are available to this conversation.".into());
    }
    Ok(format!("Tabs:\n{}", listed.join("\n")))
}
/// Whether the page at `url` is one that `listed` (`tab_list`) has.
pub(crate) fn lists_page(listed: &str, url: &str) -> bool {
    listed.lines().filter(|line| line.starts_with('[')).filter_map(|line| line.rsplit_once(" — ")).any(|(_, address)| {
        let address = address.trim_end_matches(" (in use)").trim_end_matches(" (user’s tab)");
        address.trim_end_matches('/') == url.trim_end_matches('/')
    })
}
impl Browser {
    pub(crate) async fn call(
        &self,
        server: &ToolServer,
        session: Option<&str>,
        session_bound: bool,
        params: &Value,
        cancel: CancellationToken,
        progress: Option<tokio::sync::mpsc::UnboundedSender<Value>>,
    ) -> Value {
        let progress = progress.zip(params["_meta"].get("progressToken").cloned());
        let acquired = tokio::select! {
            biased;
            () = cancel.cancelled() => return text("The call was stopped.", true),
            result = self.acquire_with_progress(progress) => result,
        };
        let lease = match acquired {
            Ok(lease) => lease,
            Err(error) => return text(format!("The browser couldn't start: {error}"), true),
        };
        // Resolve the caller's parent chain once for both ownership and rules.
        let live = &lease.live;
        let rights = match Access::for_session(&live.home, &live.engine, &live.secret_places, session, &cancel).await {
            Ok(rights) => rights,
            Err(why) => return text(why, true),
        };
        if let Some(session) = session && server.root_bot(rights.resources.root().unwrap_or(session)).await {
            live.tabs.lock().await.tasks.insert(session.to_owned());
        }
        let result = perform(live, server, session, session_bound, rights, params, &cancel).await;
        let mut said = match result {
            Ok(value) => value,
            Err(error) => text(format!("The browser ran into a problem: {error}"), true),
        };
        for part in said["content"].as_array_mut().into_iter().flatten().filter(|part| part["type"] == "text") {
            part["text"] = json!(live.codes.hide(words(&part["text"])));
        }
        said
    }
}

#[cfg(test)]
mod tests {
    use super::lists_page;

    #[test]
    fn a_page_is_the_conversations_where_its_tabs_list_it() {
        let listed = "Tabs:\n[2] Check — https://bank.example/check\n[4] News — today — https://news.example/ (user’s tab) (in use)\n[5] New tab — empty";
        for url in ["https://bank.example/check", "https://news.example", "https://news.example/"] {
            assert!(lists_page(listed, url), "{url}");
        }
        for url in ["https://bank.example/", "https://bank.example/check?to=1", "today"] {
            assert!(!lists_page(listed, url), "{url}");
        }
        assert!(!lists_page("No tabs are available to this conversation.", "https://bank.example/check"));
    }
}
