//! Chief on a model that needs no account. OpenCode alone gives some away, so it's installed for
//! that where it isn't, and asked which are free now. Once someone is signed in to an agent, Chief
//! goes on with that one's model (`primary.rs`).

use std::{sync::Mutex, time::Duration};

use http::StatusCode;
use kuvo_protocol::routes::{get_kuvo_free_model as read, delete_kuvo_free_model as drop_it, post_kuvo_free_model as want};
use kuvo_server::{Access, Caller, DispatchRequest, Dispatcher, LocalOrigin, Refusal, Registry, RouteReply, Transport};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::{Bots, here::BotHere};

pub(super) const FEATURE: &str = "free.model";

/// Those that OpenCode says learn nothing from what they're sent, best first
/// (https://opencode.ai/docs/zen on 2026-12-27). Any other may.
const LEARN_NOTHING: [&str; 3] = ["deepseek-v4.1-flash-free", "hy4-flash-free", "muse-ember-1.1-free"];
const PROVIDER: &str = "opencode";
const INSTALL: &str = "kuvo/agents/api/integration/opencode-agent/install";
/// How long OpenCode has to start and say what's free.
const SAYS_WITHIN: Duration = Duration::from_secs(90);

/// In Chief's `bot.json`: the model he was given for want of an agent, by `id` and `name`, and
/// whether it `learns`. It counts only while he's still on it.
const GIVEN: &str = "freeModel";

#[derive(Clone, Debug, PartialEq)]
enum Stage {
    Installing,
    Asking,
    /// Why it came to nothing, in a sentence.
    Failed(String),
    /// Only ones that may learn are free: it would be this one.
    Learns(String),
    NoneFree,
    Given(Value),
}

/// Where the free model asked for is, until Chief has it. A box that starts over has none asked
/// for: what it was installing goes on, and it's a press away again.
#[derive(Default)]
pub(super) struct State {
    chief: Choice,
    // Only the latest request for each open conversation, for at most ten minutes.
    targets: Mutex<std::collections::BTreeMap<String, (std::time::Instant, std::sync::Arc<Choice>)>>,
    /// Held while OpenCode's install stops for one given up: another asked for waits, or it would
    /// join that install and end with it.
    stopping: tokio::sync::Mutex<()>,
}

impl State {
    fn target(&self, session: &str) -> std::sync::Arc<Choice> {
        let mut all = self.targets.lock().expect("free model requests");
        all.retain(|_, (at, _)| at.elapsed() < Duration::from_secs(600));
        let (at, choice) = all.entry(session.to_owned()).or_insert_with(|| (std::time::Instant::now(), Default::default()));
        *at = std::time::Instant::now();
        choice.clone()
    }
}

impl std::ops::Deref for State {
    type Target = Choice;
    fn deref(&self) -> &Choice { &self.chief }
}

#[derive(Default)]
pub(super) struct Choice {
    now: Mutex<Option<(Stage, CancellationToken)>>,
}

impl Choice {
    fn begin(&self) -> CancellationToken {
        self.end();
        let wanted = CancellationToken::new();
        *self.now.lock().expect("free model") = Some((Stage::Installing, wanted.clone()));
        wanted
    }

    /// Where it is now (none: over), for as long as it's this one that's `wanted`.
    fn at(&self, wanted: &CancellationToken, stage: Option<Stage>) -> bool {
        let mut now = self.now.lock().expect("free model");
        if wanted.is_cancelled() {
            return false;
        }
        *now = stage.map(|stage| (stage, wanted.clone()));
        true
    }

    /// Not wanted any more. Whether it was.
    pub(super) fn end(&self) -> bool {
        let ended = self.now.lock().expect("free model").take();
        ended.inspect(|(_, wanted)| wanted.cancel()).is_some()
    }

    pub(super) fn coming(&self) -> bool {
        matches!(*self.now.lock().expect("free model"), Some((Stage::Installing | Stage::Asking, _)))
    }

    /// What Chief's guide says of it (`free`): its `state`, its words, what can be done, and what's
    /// being done now.
    pub(super) fn said(&self) -> Value {
        let now = self.now.lock().expect("free model").as_ref().map(|(stage, _)| stage.clone());
        let coming = |now: &str| json!({
            "state": "coming", "now": now,
            "words": "Free models need no account. I’ll start on one that doesn’t learn from what you send.",
        });
        match now {
            None => json!({ "state": "offered", "label": "Use a Free Model" }),
            Some(Stage::Installing) => coming("Installing OpenCode, which runs them"),
            Some(Stage::Asking) => coming("Asking OpenCode which are free now"),
            Some(Stage::Failed(why)) => json!({ "state": "failed", "words": why, "label": "Try Again" }),
            Some(Stage::Learns(model)) => json!({
                "state": "learns", "label": "Use It Anyway", "model": model,
                "words": format!("Every model that’s free right now may learn from what you send. This would be {model}."),
            }),
            Some(Stage::Given(model)) => json!({"state":"given", "model":model}),
            Some(Stage::NoneFree) => json!({ "state": "none", "words": "OpenCode has no free model right now." }),
        }
    }
}

/// Of the models free now (each its ID and name), the one for Chief: the first known to learn
/// nothing, else the first there is, which may (`learns`).
fn pick(free: Vec<(String, String)>) -> Option<Value> {
    let known = LEARN_NOTHING.iter().find_map(|id| free.iter().find(|(free, _)| free == id));
    let (id, name) = known.or_else(|| free.first())?;
    // ("DeepSeek V4.1 Flash Free")
    let short = name.rsplit_once(' ').filter(|(_, end)| end.eq_ignore_ascii_case("free")).map_or(name.as_str(), |(name, _)| name);
    Some(json!({ "id": id, "name": short, "learns": known.is_none() }))
}

/// The one `bot` was given for want of an agent, while he's on it.
fn given(bot: &BotHere) -> Option<&Value> {
    let (given, model) = (bot.described.get(GIVEN)?, bot.described.get("model")?);
    (model["providerID"] == PROVIDER && given["id"].is_string() && given["id"] == model["id"]).then_some(given)
}

/// The same as a conversation's model.
pub(super) fn stand_in(bot: &BotHere) -> Option<Value> {
    given(bot).map(|given| json!({ "providerID": PROVIDER, "id": given["id"] }))
}

/// What Chief's guide says of the one he's on.
pub(super) fn said_of(bot: &BotHere) -> Option<Value> {
    let given = given(bot)?;
    let model = given["name"].as_str()?;
    let words = if given["learns"] == false {
        format!("I’m on {model}. It’s free, and doesn’t learn from what you send.")
    } else {
        format!("I’m on {model}. It’s free, and may learn from what you send.")
    };
    Some(json!({ "state": "given", "words": words, "model": model }))
}

/// How the install came out.
enum Installed {
    There,
    Cancelled,
    Not(String),
}

/// OpenCode installed, or its install under way joined. One that's there already is left as it is.
async fn install(dispatcher: &Dispatcher) -> Installed {
    let (status, said) = ask(dispatcher, http::Method::POST).await;
    let data = &said["data"];
    if status.is_success() && data["installed"] == true {
        Installed::There
    } else if data["cancelled"] == true {
        Installed::Cancelled
    } else {
        let why = data["message"].as_str().or_else(|| said["message"].as_str());
        Installed::Not(why.unwrap_or("OpenCode couldn’t be installed. Try again.").to_owned())
    }
}

async fn ask(dispatcher: &Dispatcher, method: http::Method) -> (StatusCode, Value) {
    let caller = Caller::Local(Transport::Http { origin: LocalOrigin::Direct, internal: true });
    let request = DispatchRequest { method, path: INSTALL.into(), headers: Default::default(), body: Default::default(), caller };
    crate::accounts::said(dispatcher.dispatch(request, Default::default()).await).await
}

impl Bots {
    /// Chief put on a model that needs no account, as soon as there's one; answered at once, his
    /// guide says how it goes. `learns`: on one that may learn from what it's sent too.
    pub(super) fn want_free_model(&self, learns: bool, dispatcher: Dispatcher) -> Result<(), (u16, String)> {
        let Some(chief) = self.chief_here() else {
            return Err((409, "Chief isn’t on this computer.".into()));
        };
        if self.inner.peers.view().local.agent_signed_in == Some(true) {
            return Err((409, "You’re signed in to an agent already, so Chief works with that one.".into()));
        }
        let wanted = self.inner.free_model.begin();
        self.changed();
        let bots = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                () = wanted.cancelled() => {}
                () = bots.get_free_model(&chief, learns, &wanted, &dispatcher) => {}
            }
        });
        Ok(())
    }

    /// Not wanted any more: OpenCode's install stops too, unless something else waits for it.
    pub(super) async fn drop_free_model(&self, keep_install: bool, dispatcher: Dispatcher) {
        let stops = self.inner.free_model.coming() && !keep_install;
        let _stopping = if stops { Some(self.inner.free_model.stopping.lock().await) } else { None };
        if self.inner.free_model.end() {
            self.changed();
        }
        if stops {
            ask(&dispatcher, http::Method::DELETE).await;
        }
    }

    /// `chief` as he was when it was asked for: a model picked for him since is kept.
    async fn get_free_model(&self, chief: &BotHere, learns: bool, wanted: &CancellationToken, dispatcher: &Dispatcher) {
        let model = match self.free_choice(learns, dispatcher, &self.inner.free_model, wanted).await {
            Ok(model) => model,
            Err(stage) => {
                if self.inner.free_model.at(wanted, stage) { self.changed(); }
                return;
            }
        };
        let at = |stage| { if self.inner.free_model.at(wanted, stage) { self.changed(); } };
        let on = json!({ "providerID": PROVIDER, "id": model["id"] });
        let before = chief.described.get("model");
        if let Err(error) = self.put_primary_on(chief, &on, Some(model), |now| super::edit::same_model(now, before)).await {
            return at(Some(Stage::Failed(format!("Chief couldn’t be put on it: {error}. Try again."))));
        }
        at(None);
    }

    async fn free_choice(&self, learns: bool, dispatcher: &Dispatcher, state: &Choice, wanted: &CancellationToken) -> Result<Value, Option<Stage>> {
        let at = |stage: Option<Stage>| {
            if state.at(wanted, stage) && std::ptr::eq(state, &self.inner.free_model.chief) {
                self.changed();
            }
        };
        drop(self.inner.free_model.stopping.lock().await);
        match install(dispatcher).await {
            Installed::There => at(Some(Stage::Asking)),
            Installed::Cancelled => return Err(None),
            Installed::Not(why) => return Err(Some(Stage::Failed(why))),
        }
        let engine = self.inner.engine.work_engine();
        let Some(free) = tokio::time::timeout(SAYS_WITHIN, engine.free_models()).await.ok().flatten() else {
            return Err(Some(Stage::Failed("OpenCode didn’t say which models are free. Try again.".into())));
        };
        let Some(model) = pick(free) else { return Err(Some(Stage::NoneFree)) };
        if model["learns"] == true && !learns {
            return Err(Some(Stage::Learns(model["name"].as_str().unwrap_or_default().to_owned())));
        }
        Ok(model)
    }

    async fn free_for(&self, id: &str, start: Option<(bool, Dispatcher)>) -> Result<Value, Refusal> {
        let before = if id == "new" { Value::Null } else {
            self.inner.engine.work_engine().session_data(id).await
                .map_err(|_| Refusal::new(StatusCode::NOT_FOUND, "That conversation isn’t here."))?["model"].clone()
        };
        let state = self.inner.free_model.target(id);
        if let Some((learns, dispatcher)) = start {
            let wanted = state.begin();
            let (bots, state, id) = (self.clone(), state.clone(), id.to_owned());
            tokio::spawn(async move {
                let stage = tokio::select! {
                    () = wanted.cancelled() => return,
                    answer = bots.free_choice(learns, &dispatcher, &state, &wanted) => match answer {
                        Ok(model) => {
                            let on = json!({"providerID":PROVIDER, "id":model["id"]});
                            if id == "new" || bots.choose_for_wait(&id, &before, &on).await {
                                Some(Stage::Given(on))
                            } else {
                                Some(Stage::Failed("The conversation changed. Choose the model again.".into()))
                            }
                        }
                        Err(stage) => stage,
                    }
                };
                state.at(&wanted, stage);
            });
        }
        let mut said = state.said();
        if kuvo_setup::leaving::rented(&self.inner.home) {
            said["note"] = json!("May not answer from a rented computer");
        }
        Ok(said)
    }

    /// A model given away noted with the one `fields` have, or none any more.
    pub(super) fn note_free(fields: &mut Map<String, Value>, free: Option<Value>) {
        match free {
            Some(free) => fields.insert(GIVEN.into(), free),
            None => fields.remove(GIVEN),
        };
    }
}

pub(super) fn register(bots: &Bots, routes: &mut Registry) {
    let here = bots.clone();
    routes.register::<read::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let id = call.request.path.split_once('?').and_then(|(_, query)| query.split('&').find_map(|pair| pair.strip_prefix("for=")));
            let answer = match id {
                Some(id) => bots.free_for(id, None).await?,
                None => bots.inner.free_model.said(),
            };
            Ok(RouteReply::json::<200>(super::routes::typed(answer)?))
        }
    });
    let here = bots.clone();
    routes.register::<want::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let body = super::routes::body_of(&call);
            let learns = body["learns"] == true;
            if let Some(id) = body["for"].as_str() {
                let answer = bots.free_for(id, Some((learns, call.dispatcher()))).await?;
                return Ok(RouteReply::json::<200>(super::routes::typed(answer)?));
            }
            bots.want_free_model(learns, call.dispatcher()).map_err(super::routes::refused)?;
            Ok(RouteReply::json::<200>(super::routes::typed(json!({}))?))
        }
    });
    let here = bots.clone();
    routes.register::<drop_it::Spec, _, _>(Access::DesktopOrPaired, move |call| {
        let bots = here.clone();
        async move {
            let keep = call.request.path.split_once('?').is_some_and(|(_, query)| query.split('&').any(|pair| pair == "install=keep"));
            bots.drop_free_model(keep, call.dispatcher()).await;
            Ok::<_, Refusal>(RouteReply::json::<200>(super::routes::typed(json!({}))?))
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free(models: &[(&str, &str)]) -> Vec<(String, String)> {
        models.iter().map(|(id, name)| ((*id).to_owned(), (*name).to_owned())).collect()
    }

    #[test]
    fn a_free_model_that_learns_nothing_comes_first_and_any_other_is_asked_about() {
        let all = free(&[("big-pickle", "Big Pickle"), ("muse-ember-1.1-free", "Muse Ember 1.1 Free"), ("deepseek-v4.1-flash-free", "DeepSeek V4.1 Flash Free")]);
        assert_eq!(pick(all), Some(json!({ "id": "deepseek-v4.1-flash-free", "name": "DeepSeek V4.1 Flash", "learns": false })));
        // (One nobody has said anything of yet may learn.)
        assert_eq!(pick(free(&[("new-free", "New Free"), ("big-pickle", "Big Pickle")])), Some(json!({ "id": "new-free", "name": "New", "learns": true })));
        assert_eq!(pick(Vec::new()), None);
    }

    #[test]
    fn what_was_given_counts_while_chief_is_on_it() {
        let bot = |model: Value| {
            let described = json!({ "model": model, GIVEN: { "id": "hy4-flash-free", "name": "Hy4 Flash", "learns": false } });
            BotHere { id: "bot_primary0".into(), folder: "bot_primary0".into(), described: described.as_object().unwrap().clone(), session: "ses_chief".into(), agents: true, unfinished: false }
        };
        let on = bot(json!({ "providerID": "opencode", "id": "hy4-flash-free" }));
        assert_eq!(stand_in(&on), Some(json!({ "providerID": "opencode", "id": "hy4-flash-free" })));
        assert_eq!(said_of(&on).unwrap()["words"], "I’m on Hy4 Flash. It’s free, and doesn’t learn from what you send.");
        // The person picked another since.
        let picked = bot(json!({ "providerID": "opencode", "id": "big-pickle" }));
        assert_eq!((stand_in(&picked), said_of(&picked)), (None, None));
    }

    /// One asked for again, or called off, never says how the one before went on.
    #[test]
    fn only_the_one_that_is_wanted_says_where_it_is() {
        let state = State::default();
        let first = state.begin();
        let second = state.begin();
        assert!(first.is_cancelled() && !state.at(&first, Some(Stage::Failed("Too late".into()))));
        assert_eq!(state.said()["state"], "coming");
        assert!(state.at(&second, Some(Stage::Learns("Big Pickle".into()))) && !state.coming());
        assert_eq!(state.said()["label"], "Use It Anyway");
        assert!(state.end() && !state.end());
        assert!(!state.at(&second, None));
        assert_eq!(state.said()["state"], "offered");
    }
}
