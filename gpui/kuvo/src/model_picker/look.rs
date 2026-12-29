//! Asking for the picker's models again (`kuvo/models/look`): the refresh at the end of its search,
//! which says beside it when nothing's new, and the line at the picker's foot for what the person
//! can act on. The words are the box's; how long ago is counted here.

use std::time::Duration;

use gpui::{App, AppContext as _, ClickEvent, Context, SharedString, Task, Window};
use kuvo_box::{
    client::BoxClient,
    error::{Error, Result},
    look::{self, Lines, Look, Tone},
};
use kuvo_ui::{LineTone, PickerLine, PickerRefresh};

use super::{ModelPicker, Shown};

/// How often the line is asked for while something's under way, where nothing says it ended (a
/// computer reached over SSH).
const UNDER_WAY: Duration = Duration::from_secs(2);
/// How often "5 minutes ago" is counted again. Nothing is asked.
const COUNTED: Duration = Duration::from_secs(30);
/// How long "Nothing new" stays beside the refresh.
const NOTED: Duration = Duration::from_secs(5);

/// What was pressed, to press again where it didn't work.
#[derive(Clone)]
enum Press {
    /// Whose models are asked for (none: every agent's).
    Look(Option<String>),
    Update { early: bool, providers: Vec<String> },
}

pub(super) struct Looking {
    /// As its box last said, and when that was here (ms).
    told: Option<(Look, f64)>,
    /// When this picker opened, on the box's clock: news from before isn't news.
    opened: Option<f64>,
    /// What didn't work from here, and why.
    problem: Option<(Press, String)>,
    /// The box couldn't be reached.
    away: Option<SharedString>,
    /// A press on its way.
    sending: Option<Press>,
    /// News that ended by then, with nothing to act on, was beside the refresh long enough.
    noted: f64,
    noting: Option<Task<()>>,
    wake: async_channel::Sender<()>,
}

impl Looking {
    /// The box's clock now.
    fn now(&self) -> Option<f64> {
        let (look, taken) = self.told.as_ref()?;
        Some(look.at + (crate::time::now_ms() - taken).max(0.))
    }

    fn take(&mut self, look: Look) {
        self.opened.get_or_insert(look.at);
        self.told = Some((look, crate::time::now_ms()));
        self.away = None;
    }

    fn missed(&mut self, error: &Error, client: &BoxClient, press: Press) {
        if client.asleep() && !kuvo_box::boxes::wake_failed(error) {
            // (It sleeps, and looking doesn't wake it: what it last said stays. A press does.)
        } else if matches!(error, Error::NotRunning(_) | Error::Unreachable(_)) {
            self.away = Some(if client.here() { "Kuvo isn’t answering".into() } else { format!("{} is offline", client.describe()).into() });
        } else {
            self.problem = Some((press, kuvo_box::accounts::said(error)));
        }
    }

    /// The lines of `provider`'s models (none: every agent's).
    fn lines(&self, provider: Option<&str>, agent: bool) -> Option<&Lines> {
        let (look, _) = self.told.as_ref()?;
        match provider {
            None => look.all.as_ref(),
            // (An agent's account its box says nothing of has none; another provider's OpenCode
            // lists.)
            Some(provider) => look.agents.get(provider).or(look.others.as_ref().filter(|_| !agent)),
        }
    }
}

/// How the list on screen stands.
struct Stands<'a> {
    /// Whose models it lists (none: every agent's).
    provider: Option<String>,
    /// None until its box has said.
    lines: Option<&'a Lines>,
    /// The box's clock.
    now: f64,
    opened: f64,
    noted: f64,
}

impl Stands<'_> {
    fn said(&self) -> Option<&look::Line> {
        Some(self.lines?.shown(self.opened))
    }

    /// Its agent's being asked.
    fn asking(&self) -> bool {
        self.said().is_some_and(|line| line.tone == Tone::Busy && line.is_passing())
    }

    /// Its last look brought nothing, just now.
    fn note(&self) -> Option<String> {
        let news = self.lines?.news.as_ref()?;
        let fresh = self.lines?.news_at.is_some_and(|at| at > self.opened.max(self.noted));
        (fresh && news.tone == Tone::Quiet).then(|| news.short.clone().unwrap_or_else(|| news.words(self.now).0))
    }
}

impl ModelPicker {
    /// How its lists stand, followed from a box that says so.
    pub(super) fn follow_look(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|client| client.advertises(look::FEATURE)) else { return };
        let (wake, woken) = async_channel::bounded::<()>(1);
        if let Some(look) = &mut self.look {
            look.wake = wake;
        } else {
            self.look = Some(Looking { told: None, opened: None, problem: None, away: None, sending: None, noted: 0., noting: None, wake });
        }
        self.model_events.push(cx.spawn(async move |this, cx| {
            let follow = client.streams().then(|| client.follow_model_changes());
            loop {
                let asked = client.clone();
                let read = cx.background_executor().spawn(async move { asked.model_look() }).await;
                let Ok(busy) = this.update(cx, |this, cx| this.take_look(read, &client, cx)) else { break };
                let mut woken = std::pin::pin!(woken.recv());
                let mut changed = std::pin::pin!(async {
                    match &follow {
                        Some(follow) => follow.updates().recv().await.is_ok(),
                        None if busy => {
                            cx.background_executor().timer(UNDER_WAY).await;
                            true
                        }
                        None => std::future::pending().await,
                    }
                });
                let again = std::future::poll_fn(|cx| {
                    use std::{future::Future, task::Poll};
                    if let Poll::Ready(woken) = woken.as_mut().poll(cx) {
                        return Poll::Ready(woken.is_ok());
                    }
                    changed.as_mut().poll(cx)
                }).await;
                if !again { break; }
            }
        }));
        self.model_events.push(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(COUNTED).await;
                if this.update(cx, |_, cx| cx.notify()).is_err() { break; }
            }
        }));
    }

    /// Whether something's under way there.
    fn take_look(&mut self, read: Result<Look>, client: &BoxClient, cx: &mut Context<Self>) -> bool {
        let opened_with = self.look.as_ref().and_then(|look| look.opened);
        let Some(looking) = self.look.as_mut() else { return false };
        match read {
            Ok(look) => looking.take(look),
            Err(error) => looking.missed(&error, client, Press::Look(None)),
        }
        let opened = opened_with.or(looking.opened).unwrap_or_default();
        let busy = looking.told.as_ref().is_some_and(|(look, _)| {
            look.agents.values().chain(&look.others).chain(&look.all).any(|lines| lines.shown(opened).tone == Tone::Busy)
        });
        self.note_nothing(cx);
        cx.notify();
        busy
    }

    /// "Nothing new" goes away by itself.
    fn note_nothing(&mut self, cx: &mut Context<Self>) {
        let Some(looking) = self.look.as_mut() else { return };
        let Some((look, _)) = &looking.told else { return };
        let over = |lines: &Lines| lines.news.as_ref().filter(|news| news.tone == Tone::Quiet).and(lines.news_at);
        let last = look.agents.values().chain(&look.others).chain(&look.all).filter_map(over).fold(0., f64::max);
        if last <= looking.noted.max(looking.opened.unwrap_or_default()) {
            return;
        }
        looking.noting = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTED).await;
            this.update(cx, |this, cx| {
                if let Some(looking) = this.look.as_mut() {
                    looking.noted = last;
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// How the list on screen stands; none where there's no agent to ask for it.
    fn stands(&self) -> Option<Stands<'_>> {
        let looking = self.look.as_ref()?;
        let (provider, agent) = match self.shown {
            Shown::Rail(rail) if self.query.trim().is_empty() => {
                let account = self.account_shown(rail).map(|account| &account.provider);
                let entry = self.catalog.entries.iter().find(|entry| entry.rail == rail && account.is_none_or(|account| &entry.provider == account))?;
                (Some(entry.provider.to_string()), entry.agent)
            }
            _ => (None, true),
        };
        let lines = looking.lines(provider.as_deref(), agent);
        if looking.told.is_some() && lines.is_none() {
            return None;
        }
        Some(Stands { provider, lines, now: looking.now().unwrap_or_default(), opened: looking.opened.unwrap_or_default(), noted: looking.noted })
    }

    /// Whether a model was listed for the first time since this picker opened.
    pub(super) fn is_new(&self, provider: &str, id: &str) -> bool {
        let Some(looking) = &self.look else { return false };
        let (Some((look, _)), Some(opened)) = (&looking.told, looking.opened) else { return false };
        look.new.iter().any(|new| new.at > opened && new.provider_id == provider && new.id == id)
    }

    /// The refresh at the end of the search, from a box that can ask.
    pub(super) fn look_refresh(&self, cx: &mut Context<Self>) -> Option<PickerRefresh> {
        let looking = self.look.as_ref()?;
        let stands = self.stands()?;
        // (One that went away mid-way isn't asking as far as anyone here knows.)
        let turning = stands.asking() && looking.away.is_none() || matches!(looking.sending, Some(Press::Look(_)));
        let said = if stands.asking() { stands.said() } else { stands.lines.map(|lines| &lines.rest) };
        let refresh = PickerRefresh::new("model-look-refresh", "Look for New Models")
            .detail(said.map(|line| line.words(stands.now).0))
            .keys("⌘R")
            // (In words too: a turning icon alone says nothing where motion is reduced.)
            .note(if turning { Some(self.client.as_ref().filter(|_| looking.sending.is_some()).and_then(crate::waking::words).unwrap_or_else(|| "Checking…".to_owned())) } else { stands.note().filter(|_| looking.away.is_none() && looking.problem.is_none()) })
            .turning(turning);
        Some(if self.can_look(&stands) { refresh.on_click(cx.listener(|this, _, _, cx| this.look_again(cx))) } else { refresh })
    }

    /// Whether the list's agent can be asked now: not while it's asked or updated already.
    fn can_look(&self, stands: &Stands) -> bool {
        self.look.as_ref().is_some_and(|looking| {
            looking.sending.is_none() && (looking.away.is_some() || stands.said().is_none_or(|line| line.tone != Tone::Busy))
        })
    }

    /// What the person can act on, at the picker's foot.
    pub(super) fn look_line(&self, cx: &mut Context<Self>) -> Option<PickerLine> {
        let looking = self.look.as_ref()?;
        let line = |title: SharedString| PickerLine::new("model-look", title).acting(looking.sending.is_some());
        if let Some((press, why)) = &looking.problem {
            let title = match press {
                Press::Look(_) => "Couldn’t check",
                Press::Update { .. } => "Update didn’t start",
            };
            return Some(line(title.into()).tone(LineTone::Warning).detail(Some(why.clone())).action("Try Again", Self::presses(press.clone(), cx)));
        }
        let stands = self.stands();
        if let Some(away) = &looking.away {
            let listed = stands.as_ref().and_then(|stands| kuvo_box::display_words::age_in_words(stands.lines?.rest.since?, stands.now));
            let provider = stands.and_then(|stands| stands.provider);
            return Some(line(away.clone()).tone(LineTone::Warning).detail(listed.map(|ago| format!("List from {ago}"))).action("Try Again", Self::presses(Press::Look(provider), cx)));
        }
        let stands = stands?;
        let said = stands.said().filter(|said| !said.is_passing())?;
        let (title, detail) = said.words(stands.now);
        let tone = match said.tone {
            Tone::Quiet | Tone::Plain => LineTone::Plain,
            Tone::Warning => LineTone::Warning,
            Tone::Busy => LineTone::Busy,
        };
        let drawn = line(title.into()).tone(tone).detail(detail);
        let Some(action) = &said.action else { return Some(drawn) };
        let press = match action.id.as_str() {
            "update" | "updateAll" | "getEarly" => Press::Update { early: action.id == "getEarly", providers: action.providers.clone() },
            "look" => Press::Look(stands.provider.clone()),
            _ => return Some(drawn),
        };
        Some(drawn.action(action.label.clone(), Self::presses(press, cx)))
    }

    fn presses(press: Press, cx: &mut Context<Self>) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static + use<> {
        let this = cx.weak_entity();
        move |_, _, cx| {
            this.update(cx, |this, cx| this.press(press.clone(), cx)).ok();
        }
    }

    /// Asks for the list on screen again, where that can be done now.
    pub(super) fn look_again(&mut self, cx: &mut Context<Self>) {
        let Some(stands) = self.stands().filter(|stands| self.can_look(stands)) else { return };
        let press = Press::Look(stands.provider);
        self.press(press, cx);
    }

    fn press(&mut self, press: Press, cx: &mut Context<Self>) {
        let (Some(client), Some(looking)) = (self.client.clone(), self.look.as_mut()) else { return };
        if looking.sending.is_some() {
            return;
        }
        looking.sending = Some(press.clone());
        let (sent, pressed) = (client.clone(), press.clone());
        let sending = cx.background_spawn(async move {
            match pressed {
                Press::Look(provider) => sent.look_for_models(provider.as_deref()).map(Some),
                Press::Update { early, providers } => {
                    for provider in &providers {
                        if early { sent.early_versions(provider, "get")? } else { sent.update_agent(provider)? }
                    }
                    Ok(None)
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let answer: Result<Option<Look>> = sending.await;
            this.update(cx, |this, cx| {
                let Some(looking) = this.look.as_mut() else { return };
                looking.sending = None;
                looking.problem = None;
                match answer {
                    Ok(Some(look)) => looking.take(look),
                    Ok(None) => looking.away = None,
                    Err(error) => looking.missed(&error, &client, press),
                }
                // (Read again: what's under way is followed from here.)
                looking.wake.try_send(()).ok();
                this.note_nothing(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}
