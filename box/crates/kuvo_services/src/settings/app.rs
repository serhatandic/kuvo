//! The app's own settings, for agents: the page `app` of `settings_read` and `settings_change`.
//! They belong to the device the app is on, so the app keeps them itself (one file, held in memory
//! while it runs), and its computer can only ask it. The app says them here as it opens and as they
//! change, and hears here what's wished: it makes the change as its own control would, and says
//! them again with what came of it. What an agent may do with each, and its words, are this side's.
//!
//! All of them are harmless and easy to put back, so they're done at once, with Undo. With the app
//! closed nothing is kept for later: a look that changes hours after it was asked for only surprises.
use super::{by_agents::*, *};
use crate::proposals::Later;
use kuvo_peers::at_computer::Place;
use kuvo_protocol::routes::{get_kuvo_app_settings_events as app_events, post_kuvo_app_settings as app_says};
use sha2::{Digest, Sha256};
use std::{fmt::Write as _, sync::Mutex as Lock};
use tokio::sync::{mpsc, oneshot};

/// The page's name in the tools.
pub const PAGE: &str = "app";
/// How long the app may take to make a change.
const ANSWERS: Duration = Duration::from_secs(10);
/// How long an app that just connected may take to say its settings.
const SAYS: Duration = Duration::from_secs(3);
const TRAY: &str = "tray";

/// Every one an agent may change: its row, where the person finds it, and more words to find it by.
/// What an app says beyond these isn't told: this Kuvo doesn't know what it would do.
const ROWS: &[(&str, &str, &str)] = &[
    ("theme", "General › Light or dark", "appearance mode night day follow system look colours colors"),
    ("theme-light", "General › Theme when light", "themes appearance look colours colors"),
    ("theme-dark", "General › Theme when dark", "themes appearance look colours colors"),
    ("text-size", "General › Text size", "font bigger smaller larger zoom appearance"),
    ("shows-*", "General › Sidebar shows", "hide show areas bots sessions work queue library marketplace insights"),
    ("send-with", "General › Send with", "return enter key keyboard send a message new line"),
    ("editor", "General › Open code and text in", "editor files"),
    (TRAY, "General › Show in the menu bar, taskbar or top bar", "tray icon"),
    ("notify-*", "Notifications › Notify Me When", "notifications alerts session finishes needs you bot group chat writes mute"),
    ("sound", "Notifications › Play a sound", "sounds notifications mute quiet silent"),
];
/// What's on the same pages and only the person changes.
const PERSONS: &str = "Only the person changes what's shared about how Kuvo is used, whether their system lets Kuvo notify them, and their Kuvo Account: Settings in the app.";
const LINE: &str = "how the app itself looks, sounds and notifies on the computer the person is at: light or dark, themes, text size, what the sidebar shows, the key that sends";

fn known(row: &str) -> bool {
    ROWS.iter().any(|(id, ..)| id.strip_suffix('*').map_or(*id == row, |start| row.starts_with(start)))
}

struct App {
    serial: u64,
    id: String,
    wishes: mpsc::UnboundedSender<Value>,
    page: Option<Value>,
}

#[derive(Default)]
struct State {
    apps: Vec<App>,
    serial: u64,
    waiting: BTreeMap<String, oneshot::Sender<Result<(), String>>>,
}

/// This computer's app, as it says itself.
#[derive(Clone)]
pub struct AppSettings(Arc<Inner>);

struct Inner {
    state: Lock<State>,
    /// Held from reading the app's settings to reading what a change made of them: one at a time.
    turn: tokio::sync::Mutex<()>,
    said: watch::Sender<u64>,
    /// The computers whose app is open.
    places: watch::Receiver<Vec<Place>>,
}

/// An app's say ends as it stops following.
struct Following(AppSettings, u64);

impl Drop for Following {
    fn drop(&mut self) {
        self.0.state().apps.retain(|app| app.serial != self.1);
        self.0.0.said.send_modify(|said| *said += 1);
    }
}

/// How this computer's app stands.
enum Open {
    Page(Value),
    /// It's open, and hasn't said them (an older one never does).
    Silent,
    Closed,
}

impl AppSettings {
    pub fn new(places: watch::Receiver<Vec<Place>>) -> Self {
        Self(Arc::new(Inner { state: Lock::default(), turn: Default::default(), said: watch::channel(0).0, places }))
    }

    /// The computers whose app is open now, and which of them the person is at.
    pub fn places(&self) -> Vec<Place> {
        self.0.places.borrow().clone()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn register(&self, routes: &mut Registry) {
        let here = self.clone();
        routes.register::<app_events::Spec, _, _>(Access::LocalApp, move |call| {
            let here = here.clone();
            async move {
                let query = call.request.path.split_once('?').map_or("", |(_, query)| query);
                let id = form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == "app").map(|(_, id)| id.into_owned()).unwrap_or_default();
                let (wishes, heard) = mpsc::unbounded_channel();
                let _ = wishes.send(json!({ "say": true }));
                let following = {
                    let mut state = here.state();
                    state.serial += 1;
                    let serial = state.serial;
                    state.apps.push(App { serial, id, wishes, page: None });
                    Following(here.clone(), serial)
                };
                Ok(RouteReply::ndjson::<200>(futures_util::stream::unfold((heard, following), move |(mut heard, following)| {
                    let cancel = call.cancel.clone();
                    async move {
                        let wish = tokio::select! { wish = heard.recv() => wish?, () = cancel.cancelled() => return None };
                        let line = serde_json::from_value(wish).map_err(io::Error::other).and_then(JsonLine::new);
                        Some((line, (heard, following)))
                    }
                })))
            }
        });
        let here = self.clone();
        routes.register::<app_says::Spec, _, _>(Access::LocalApp, move |call| {
            let here = here.clone();
            async move {
                let mut given = json!(call.body);
                let mut state = here.state();
                let id = given["app"].as_str().unwrap_or_default();
                let app = state.apps.iter_mut().rev().find(|app| app.id == id)
                    .ok_or_else(|| Refusal::new(StatusCode::NOT_FOUND, "Follow kuvo/app-settings/events first."))?;
                app.page = Some(dressed(given["page"].take()));
                let answer = given["did"].as_str().and_then(|wish| state.waiting.remove(wish));
                drop(state);
                if let Some(answer) = answer {
                    let _ = answer.send(given["refused"].as_str().map_or(Ok(()), |why| Err(why.to_owned())));
                }
                here.0.said.send_modify(|said| *said += 1);
                Ok(RouteReply::json::<200>(app_says::Status200 { taken: true }))
            }
        });
    }

    /// The app opened last, once it has said its settings.
    async fn open(&self) -> Open {
        let mut said = self.0.said.subscribe();
        let now = || match self.state().apps.last() {
            Some(app) => app.page.clone().map_or(Open::Silent, Open::Page),
            None if self.0.places.borrow().iter().any(|place| place.key.is_none()) => Open::Silent,
            None => Open::Closed,
        };
        let _ = tokio::time::timeout(SAYS, async {
            while matches!(now(), Open::Silent) && said.changed().await.is_ok() {}
        }).await;
        now()
    }

    /// `changes` made by the app, in their order (`[{row, value}]`).
    async fn wish(&self, changes: Vec<Value>) -> Result<(), String> {
        let mut bytes = [0u8; 12];
        getrandom::fill(&mut bytes).map_err(|error| error.to_string())?;
        let id: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let (answer, answered) = oneshot::channel();
        {
            let mut state = self.state();
            let app = state.apps.last().ok_or(CLOSED)?;
            app.wishes.send(json!({ "wish": { "id": id, "changes": changes } })).map_err(|_| CLOSED)?;
            state.waiting.insert(id.clone(), answer);
        }
        match tokio::time::timeout(ANSWERS, answered).await {
            Ok(Ok(done)) => done,
            _ => {
                self.state().waiting.remove(&id);
                Err("The app didn't answer in time, so it may have changed. Read this page again before you try again.".into())
            }
        }
    }
}

const CLOSED: &str = "Kuvo's app was closed, so nothing was changed.";

/// The app's rows as a settings page has them: only what's known here, each with its revision.
fn dressed(mut page: Value) -> Value {
    for group in page["groups"].as_array_mut().into_iter().flatten() {
        if let Some(rows) = group["rows"].as_array_mut() {
            rows.retain(|row| row["id"].as_str().is_some_and(known));
            rows.iter_mut().for_each(stamp);
        }
    }
    page
}

fn stamp(row: &mut Value) {
    let digest = Sha256::digest(json!([row["id"], row["value"]]).to_string());
    row["revision"] = json!(digest[..6].iter().map(|byte| format!("{byte:02x}")).collect::<String>());
    if row.get("can").is_none() {
        row["can"] = json!(true);
    }
}

/// A row's place, as the person finds it: "General › Text size".
fn heading_of(page: &Value, id: &str) -> String {
    let groups = || page["groups"].as_array().into_iter().flatten();
    groups().find_map(|group| {
        let row = group["rows"].as_array()?.iter().find(|row| row["id"] == id)?;
        Some(format!("{} › {}", group["title"].as_str()?, row["title"].as_str()?))
    }).unwrap_or_else(|| id.to_owned())
}

/// What a change of `row` made different, the pick of light or dark last: picking a theme can turn
/// the app to it. Anything else that differs is somebody else's change.
fn differs(before: &Value, after: &Value, row: &str) -> Vec<(String, Value, Value)> {
    let rows = |page: &Value| page["groups"].as_array().into_iter().flatten().flat_map(|group| group["rows"].as_array().into_iter().flatten()).cloned().collect::<Vec<_>>();
    let mut out: Vec<_> = rows(after).into_iter().filter_map(|now| {
        let id = now["id"].as_str().filter(|id| *id == row || (*id == "theme" && row.starts_with("theme-")))?.to_owned();
        let was = find_row(before, &id)?;
        (was["value"] != now["value"]).then(|| (id, was["value"].clone(), now["value"].clone()))
    }).collect();
    out.sort_by_key(|(id, ..)| id == "theme");
    out
}

impl AgentSettings {
    /// What's found by words of the app's own, wherever the app is.
    pub(super) fn app_found(words: &[String]) -> Vec<String> {
        ROWS.iter().filter(|(_, title, more)| {
            let text = format!("{title} {more}").to_lowercase();
            words.iter().all(|word| text.contains(word.as_str()))
        }).map(|(_, title, _)| format!("page {PAGE}: {title}")).collect()
    }

    pub(super) fn app_line() -> String {
        format!("\n- {PAGE}: The app · {LINE}")
    }

    /// This computer's app and its rows, or why there are none.
    async fn app_page(&self, name: &str) -> Result<Value, String> {
        let mut page = match self.app.open().await {
            Open::Page(page) => page,
            Open::Silent => return Err(format!("Kuvo's app on {name} is open and doesn't say its settings: it needs a restart, or its update.")),
            Open::Closed => return Err(format!("Kuvo's app isn't open on {name}, and it keeps these settings itself, so they can't be read or changed now. Nothing is kept for later: tell the user it works once the app is open there.")),
        };
        if let Some(tray) = self.tray(None).await.ok().filter(|tray| tray["available"] != false) {
            let mut row = json!({ "id": TRAY, "title": tray_title(), "kind": "switch", "value": tray["enabled"] });
            stamp(&mut row);
            if let Some(rows) = page["groups"].as_array_mut().and_then(|groups| groups.iter_mut().find(|group| group["title"] == "General")).and_then(|group| group["rows"].as_array_mut()) {
                rows.push(row);
            }
        }
        Ok(page)
    }

    /// Kuvo in the menu bar or taskbar, which this computer keeps itself.
    async fn tray(&self, enabled: Option<bool>) -> Result<Value, String> {
        let ctx = self.context(Some(DispatchRequest {
            method: Method::GET,
            path: "kuvo/settings".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::App, internal: false }),
        }))?;
        let (method, body) = enabled.map_or((Method::GET, None), |enabled| (Method::PUT, Some(json!({ "enabled": enabled }))));
        match ctx.ask(method, "kuvo/box/tray", body).await {
            Ok(tray) => Ok(tray),
            Err(refusal) => Err(pages::said(refusal, "It couldn't be changed.").await),
        }
    }

    async fn own_name(&self) -> Result<String, String> {
        Ok(pages::computer_title(&self.context(None)?).await)
    }

    pub(super) async fn read_app(&self, args: &serde_json::Map<String, Value>) -> Result<String, String> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let name = self.own_name().await?;
        let page = self.app_page(&name).await?;
        let mut out = format!("The app on {name} (page {PAGE}). Each of these you can change; send {name} as computer with it.");
        if let Some(id) = text("row") {
            let row = find_row(&page, id).ok_or_else(|| format!("It has no row {id} now. Read the page for its rows."))?;
            let _ = write!(out, "\n{}", app_row(row, true));
            return Ok(out);
        }
        let words = search::words(text("find").unwrap_or_default());
        let mut said = false;
        for group in page["groups"].as_array().into_iter().flatten() {
            let title = group["title"].as_str().unwrap_or_default();
            let rows: Vec<&Value> = group["rows"].as_array().into_iter().flatten().filter(|row| {
                let id = row["id"].as_str().unwrap_or_default();
                let more = ROWS.iter().find(|(known, ..)| known.strip_suffix('*').map_or(*known == id, |start| id.starts_with(start))).map_or("", |(_, _, more)| more);
                let text = format!("{id} {title} {} {more}", row["title"].as_str().unwrap_or_default()).to_lowercase();
                words.iter().all(|word| text.contains(word.as_str()))
            }).collect();
            if rows.is_empty() { continue; }
            said = true;
            let _ = write!(out, "\n{title}");
            for row in rows { let _ = write!(out, "\n{}", app_row(row, false)); }
        }
        out.push_str(if said { "\n" } else { "\nNothing on this page has those words.\n" });
        out.push_str(PERSONS);
        Ok(out)
    }

    pub(super) async fn change_app(&self, args: &serde_json::Map<String, Value>) -> Result<Did, String> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let id = text("row").ok_or("Say which row.")?;
        if !known(id) {
            return Err(format!("The app has no row {id} to change. {PERSONS}"));
        }
        let value = args.get("value").filter(|value| !value.is_null()).ok_or("Give the row's new value: these have no actions.")?;
        let was = text("was").ok_or("Send was, the revision settings_read gave with it.")?;
        let name = self.own_name().await?;
        let _turn = self.app.0.turn.lock().await;
        let before = self.app_page(&name).await?;
        let row = find_row(&before, id).ok_or_else(|| format!("The app on {name} has no row {id} now. Read the page for its rows."))?;
        if row["revision"] != was {
            return Err(format!("It has changed since you read it, or this is another computer's app. Now, on {name}:\n{}", app_row(row, true)));
        }
        if let Some(why) = why_not(row) { return Err(why.into()); }
        let rule: Rule = serde_json::from_value(row.clone()).map_err(|error| error.to_string())?;
        rule.fits(value).map_err(str::to_owned)?;
        if *value == row["value"] { return Err("It's already so. Nothing was changed.".into()); }
        self.set_app(vec![(id.to_owned(), value.clone())]).await?;
        // (What it is now is what the app says, never what was asked for.)
        let after = self.app_page(&name).await?;
        let changed = differs(&before, &after, id);
        let now = find_row(&after, id).filter(|_| changed.iter().any(|(each, ..)| each == id))
            .ok_or_else(|| format!("The app on {name} still has it as it was. Nothing was changed."))?;
        let title = heading_of(&after, id);
        let mut told = format!("{title} on {name}: it was {}, and is now {}.", app_value(row), app_value(now));
        for (other, ..) in changed.iter().filter(|(each, ..)| each != id) {
            let _ = write!(told, " With it, {} is now {}.", heading_of(&after, other), find_row(&after, other).map(app_value).unwrap_or_default());
        }
        let _ = write!(told, "{SEES} To put it back yourself, send value {} with was={} for {name}.", row["value"], now["revision"].as_str().unwrap_or_default());
        let kept = |which: fn(&(String, Value, Value)) -> &Value| json!(changed.iter().map(|each| json!([each.0, which(each)])).collect::<Vec<_>>());
        Ok(Did {
            told,
            step: Some(Step {
                title,
                words: format!("{} on {name}", changed_to(now)),
                back: Back { section: PAGE.into(), row: id.into(), action: None, before: kept(|each| &each.1), set: kept(|each| &each.2) },
            }),
        })
    }

    fn set_app(&self, changes: Vec<(String, Value)>) -> Later<'_, Result<(), String>> {
        Box::pin(async move {
            let (tray, own): (Vec<_>, Vec<_>) = changes.into_iter().partition(|(id, _)| id == TRAY);
            for (_, enabled) in tray {
                self.tray(Some(enabled.as_bool().ok_or("Send true or false.")?)).await?;
            }
            if own.is_empty() { return Ok(()); }
            self.app.wish(own.into_iter().map(|(row, value)| json!({ "row": row, "value": value })).collect()).await
        })
    }

    /// Undo of what `change_app` did, as long as nothing of it changed since.
    pub(super) async fn put_app_back(&self, back: &Back) -> Result<String, Refusal> {
        let failed = |why: String| refused(StatusCode::CONFLICT, why);
        let pairs = |list: &Value| list.as_array().into_iter().flatten().filter_map(|each| Some((each[0].as_str()?.to_owned(), each[1].clone()))).collect::<Vec<_>>();
        let name = self.own_name().await.map_err(failed)?;
        let _turn = self.app.0.turn.lock().await;
        let page = match self.app.open().await {
            Open::Page(_) => self.app_page(&name).await.map_err(failed)?,
            _ => return Err(failed(format!("Kuvo isn’t open on {name}, so this can’t be undone now. Open it there first."))),
        };
        if pairs(&back.set).iter().any(|(id, set)| find_row(&page, id).is_none_or(|row| row["value"] != *set)) {
            return Err(failed("It’s been changed again since, so it stays as it is.".into()));
        }
        self.set_app(pairs(&back.before)).await.map_err(failed)?;
        let after = self.app_page(&name).await.map_err(failed)?;
        Ok(find_row(&after, &back.row).and_then(|row| person_words(row, &row["value"])).map_or_else(|| "Put back as it was".into(), |now| format!("Back to {now}")))
    }
}

fn app_value(row: &Value) -> String {
    value_words(row, &row["value"], usize::MAX).unwrap_or_else(|| "not set".into())
}

fn app_row(row: &Value, whole: bool) -> String {
    let words = |key: &str| row[key].as_str().unwrap_or_default();
    let mut out = format!("- {}: {} = {} ", words("id"), words("title"), app_value(row));
    let _ = match why_not(row) {
        Some(why) => write!(out, "[can't be changed now: {why}]"),
        None => write!(out, "[you can] was={}", words("revision")),
    };
    if let Some(choices) = row["choices"].as_array().filter(|choices| whole || choices.len() <= 12) {
        let named: Vec<String> = choices.iter().filter_map(|each| value_words(row, &each["id"], usize::MAX)).collect();
        let _ = write!(out, "\n  choices: {}", named.join(", "));
    }
    out
}

/// As General names it on this computer.
fn tray_title() -> &'static str {
    if kuvo_os::platform::ON_MAC {
        "Show in this Mac’s menu bar"
    } else if kuvo_os::platform::ON_WINDOWS {
        "Show in this PC’s taskbar"
    } else {
        "Show in this computer’s top bar"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(theme: &str, dark: &str) -> Value {
        dressed(json!({"groups":[{"title":"General","rows":[
            {"id":"theme","title":"Light or dark","kind":"choice","value":theme,"choices":[{"id":"light","title":"Light"},{"id":"dark","title":"Dark"}]},
            {"id":"theme-dark","title":"Theme when dark","kind":"choice","value":dark,"choices":[]},
            {"id":"share-usage","title":"Share anonymous usage","kind":"switch","value":true}]}]}))
    }

    #[test]
    fn what_this_kuvo_does_not_know_is_not_said() {
        assert!(find_row(&page("light", "dusk"), "share-usage").is_none());
        assert!(!known("share-usage") && known("shows-queue") && known("notify-bots"));
    }

    #[test]
    fn a_theme_that_turned_the_app_dark_is_put_back_with_light_or_dark_last() {
        let changed = differs(&page("light", "dusk"), &page("dark", "ink"), "theme-dark");
        assert_eq!(changed, [("theme-dark".into(), json!("dusk"), json!("ink")), ("theme".into(), json!("light"), json!("dark"))]);
    }

    #[test]
    fn what_changed_beside_it_is_not_its_own() {
        assert_eq!(differs(&page("light", "dusk"), &page("dark", "ink"), "theme"), [("theme".into(), json!("light"), json!("dark"))]);
    }

    #[test]
    fn a_setting_of_the_app_is_found_by_its_words_wherever_the_app_is() {
        let found = |words: &str| AgentSettings::app_found(&search::words(words));
        assert_eq!(found("light or dark"), ["page app: General › Light or dark"]);
        assert!(found("mute").contains(&"page app: Notifications › Play a sound".to_owned()));
        assert!(found("worktrees").is_empty());
    }
}
