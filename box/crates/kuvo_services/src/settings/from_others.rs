//! `settings_read` and `settings_change` for another of the person's computers. That computer reads
//! its own pages, judges its own marks and makes the change (`answer`, called only by a computer of
//! the setup); the one with the conversation has the line with its Undo, and the card.
//!
//! A card shows what the other computer said when it was asked, and goes with that state's
//! revision: where it's another by the time of the yes, nothing is done and the card shows it as it
//! is now.
use super::{by_agents::*, *};
use crate::proposals::{Answer, AtOnce, Done, Draft, Later, View};
use serde::{Deserialize, Serialize};

/// The most of a page's words another computer is sent: a letter between them has its limit.
const WORDS: usize = 16_000;
/// The most a card's own texts take, for the same reason.
const CARD: usize = 18_000;
const UNREADABLE: &str = "Kuvo couldn't read this proposal.";

/// How another of the person's computers stands, for a card that needs it.
pub enum Stands {
    Ready,
    /// Not now, and why, as a card says it ("Lab can’t be reached now").
    Waits(String),
    /// It isn't one of them any more.
    Gone(String),
}

/// Whether what another computer asks is about the app here alone. That's taken even while this
/// computer takes no work from the others: it's harmless, and the person takes it back at once.
pub fn about_the_app(args: &serde_json::Map<String, Value>) -> bool {
    let named = |value: &Value| value.as_str().is_some_and(is_app);
    match args.get("do").and_then(Value::as_str) {
        Some("read" | "change") => named(&args.get("args").cloned().unwrap_or_default()["page"]),
        Some("undo") => named(&args.get("back").cloned().unwrap_or_default()["section"]),
        _ => false,
    }
}

/// The way to the person's other computers.
pub trait Elsewhere: Send + Sync {
    fn stands(&self, key: &str) -> Stands;
    /// `AgentSettings::answer` there, for the conversation `asker` here.
    fn ask<'a>(&'a self, key: &'a str, asker: &'a str, what: Value) -> Later<'a, Result<Value, String>>;
}

/// One of the person's other computers, as a kept change names it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Computer {
    pub key: String,
    pub name: String,
}

/// A card for a change on another computer, as it's kept.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct There {
    computer: Computer,
    asker: String,
    wanted: Wanted,
    /// As that computer said it.
    shown: View,
}

impl There {
    /// None: it's about this computer.
    pub(super) fn of(payload: &Value) -> Option<Result<Self, String>> {
        payload.get("computer")?;
        Some(serde_json::from_value(payload.clone()).map_err(|_| UNREADABLE.to_owned()))
    }
}

/// What was changed at once, as it's kept for its Undo.
#[derive(Serialize, Deserialize)]
struct Kept {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    computer: Option<Computer>,
    asker: String,
    title: String,
    back: Back,
}

/// What another computer says of a yes, or of what's taken back.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Came {
    line: String,
    words: String,
    told: String,
}

impl From<Done> for Came {
    fn from(done: Done) -> Self {
        Self { line: done.line, words: done.words, told: done.told }
    }
}

impl From<Came> for Done {
    fn from(came: Came) -> Self {
        Self { line: came.line, words: came.words, told: came.told, ..Self::default() }
    }
}

/// A change on another computer that the person decides on, for the card here.
pub fn draft(computer: Computer, asker: &str, card: &Value, reason: Option<String>) -> Result<Draft, String> {
    let mut wanted: Wanted = serde_json::from_value(card["wanted"].clone()).map_err(|_| UNREADABLE.to_owned())?;
    wanted.asked = card["asked"].as_str().map(str::to_owned);
    let shown: View = serde_json::from_value(card["shown"].clone()).map_err(|_| UNREADABLE.to_owned())?;
    let mut draft = wanted.clone().draft(reason);
    draft.key = format!("{}@{}", draft.key, computer.key);
    draft.declined = format!("You left {} on {} as it was.", wanted.title, computer.name);
    draft.payload = json!(There { computer, asker: asker.to_owned(), wanted, shown });
    Ok(draft)
}

impl Step {
    /// Its line in the conversation. `computer`: the other one it was done on.
    pub fn at_once(self, computer: Option<Computer>, asker: &str) -> AtOnce {
        AtOnce {
            kind: super::proposed::KIND,
            title: self.title.clone(),
            words: self.words,
            line: None, look: None,
            undo: "Undo",
            show: None,
            changes: Vec::new(),
            open: None,
            payload: json!(Kept { computer, asker: asker.to_owned(), title: self.title, back: self.back }),
        }
    }
}

fn cut(text: String) -> String {
    if text.len() <= WORDS {
        return text;
    }
    let mut at = WORDS;
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    let at = text[..at].rfind('\n').unwrap_or(at);
    format!("{}\nThere's more than fits here: give words in find, or read one row.", &text[..at])
}

impl AgentSettings {
    /// The way to the person's other computers, once there is one.
    pub fn reach(&self, others: Arc<dyn Elsewhere>) {
        let _ = self.others.set(others);
    }

    /// What another of the person's computers asks here for an agent there: `do` is read, change,
    /// apply (the person said yes there, to `base`) or undo.
    pub async fn answer(&self, args: &serde_json::Map<String, Value>) -> Result<Value, String> {
        let none = serde_json::Map::new();
        let given = args.get("args").and_then(Value::as_object).unwrap_or(&none);
        let part = |key: &str| args.get(key).cloned().unwrap_or_default();
        match args.get("do").and_then(Value::as_str) {
            Some("read") => self.read_for(given, true).await.map(|text| json!({ "text": cut(text) })),
            Some("change") => match self.change_for(given, true).await {
                Asked::Done(mut did) => {
                    did.told = cut(did.told);
                    Ok(json!({ "done": did }))
                }
                Asked::Refused(why) => Err(cut(why)),
                Asked::Card(wanted) => {
                    let shown = self.shown(&wanted, true).await?;
                    let card = json!({ "wanted": wanted, "asked": wanted.asked, "shown": shown });
                    if card.to_string().len() > CARD {
                        return Err("That's too much text to ask about from another computer. The person changes it in Settings, or an agent on that computer does.".into());
                    }
                    Ok(json!({ "card": card }))
                }
            },
            Some("apply") => {
                let wanted = Wanted::read(&part("wanted"))?;
                let shown = self.shown(&wanted, true).await?;
                let base = part("base");
                if shown.verb.is_none() || base != shown.base.as_str() {
                    return Ok(json!({ "changed": shown }));
                }
                match self.carried_out(&wanted, &shown.base, None, true).await {
                    Ok(done) => Ok(json!({ "done": Came::from(done) })),
                    Err(refusal) => Err(pages::said(refusal, "It couldn't be changed.").await),
                }
            }
            Some("undo") => {
                let back: Back = serde_json::from_value(part("back")).map_err(|_| UNREADABLE.to_owned())?;
                match self.put_back(&back, true).await {
                    Ok((words, changed)) => Ok(json!({ "words": words, "already": !changed })),
                    Err(refusal) => Err(pages::said(refusal, "It couldn't be put back.").await),
                }
            }
            _ => Err("Send do: read, change, apply or undo.".into()),
        }
    }

    /// The same Undo, where a change couldn't be given one.
    pub async fn take_back(&self, payload: &Value) -> Result<(), String> {
        match self.taken_back(payload).await {
            Ok(_) => Ok(()),
            Err(refusal) => Err(pages::said(refusal, "It couldn't be put back.").await),
        }
    }

    /// The computers whose app is open now.
    pub fn apps(&self) -> Vec<kuvo_peers::at_computer::Place> {
        self.app.places()
    }

    fn others(&self) -> Result<&Arc<dyn Elsewhere>, String> {
        self.others.get().ok_or_else(|| "Kuvo is still starting. Try again in a moment.".into())
    }

    pub(super) fn shown_there(&self, there: There) -> Result<View, String> {
        let mut view = there.shown;
        match self.others()?.stands(&there.computer.key) {
            Stands::Ready => {}
            Stands::Waits(why) => view.holds = Some(why),
            Stands::Gone(why) => (view.verb, view.stale) = (None, Some(why)),
        }
        Ok(view)
    }

    pub(super) async fn carried_out_there(&self, mut there: There, answer: Answer) -> Result<Done, Refusal> {
        let failed = |why: String| refused(StatusCode::CONFLICT, why);
        let what = json!({ "do": "apply", "wanted": there.wanted, "base": answer.base });
        let mut came = self.others().map_err(failed)?.ask(&there.computer.key, &there.asker, what).await.map_err(failed)?;
        if came.get("changed").is_some() {
            let name = there.computer.name.clone();
            if let Ok(shown) = serde_json::from_value::<View>(came["changed"].take()) {
                // (It can't be done as it is there now, which may pass: a page still being read, or
                // work under way. The card stays as it was, to try again.)
                if shown.verb.is_none() {
                    let why = shown.stale.unwrap_or_else(|| "It can’t be done there now.".into());
                    return Err(failed(format!("{name}: {why}")));
                }
                // (From here on the card is about what it is now.)
                there.shown = shown;
                answer.keep.payload(json!(there))?;
            }
            return Err(failed(format!("This has changed on {name} since. Look at it again, then answer.")));
        }
        let done: Came = serde_json::from_value(came["done"].take()).map_err(|_| failed(format!("{}’s answer couldn’t be read. Look there before you try again.", there.computer.name)))?;
        Ok(done.into())
    }

    /// Undo in the conversation, wherever the change was made.
    pub(super) async fn taken_back(&self, payload: &Value) -> Result<(Done, bool), Refusal> {
        let kept: Kept = serde_json::from_value(payload.clone()).map_err(|_| refused(StatusCode::NOT_FOUND, "This can't be undone any more."))?;
        let (words, changed) = match &kept.computer {
            None => self.put_back(&kept.back, false).await?,
            Some(computer) => {
                let failed = |why: String| refused(StatusCode::CONFLICT, why);
                let others = self.others().map_err(failed)?;
                if let Stands::Waits(why) | Stands::Gone(why) = others.stands(&computer.key) {
                    return Err(failed(format!("{}.", why.trim_end_matches('.'))));
                }
                let came = others.ask(&computer.key, &kept.asker, json!({ "do": "undo", "back": kept.back })).await.map_err(failed)?;
                (came["words"].as_str().unwrap_or("Put back as it was").to_owned(), came["already"] != true)
            }
        };
        let place = kept.computer.as_ref().map(|computer| format!(" on {}", computer.name)).unwrap_or_default();
        Ok((Done {
            line: format!("You undid the change to {}{place}.", kept.title),
            told: format!("The user undid your change to {}{place}. {words}.", kept.title),
            words,
            ..Done::default()
        }, changed))
    }
}
