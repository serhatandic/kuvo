//! The line under the picker's list: when the list was last checked, its refresh, and what came
//! of the last one (`kuvo/models/look`). The words are the box's; how long ago is counted here.

use std::time::Duration;

use gpui::{AnyElement, AppContext as _, Context, IntoElement, SharedString};
use kuvo_box::{
    client::BoxClient,
    error::{Error, Result},
    look::{self, Lines, Look, Tone},
};
use kuvo_ui::{LineTone, PickerLine};

use super::{ModelPicker, Shown};

/// How often the line is asked for while something's under way, where nothing says it ended (a
/// computer reached over SSH).
const UNDER_WAY: Duration = Duration::from_secs(2);
/// How often "5 minutes ago" is counted again. Nothing is asked.
const COUNTED: Duration = Duration::from_secs(30);

pub(super) struct Looking {
    /// As its box last said, and when that was here (ms).
    told: Option<(Look, f64)>,
    /// When this picker opened, on the box's clock: news from before isn't news.
    opened: Option<f64>,
    /// What didn't work from here: a title, and why.
    problem: Option<(SharedString, Option<String>)>,
    /// The box couldn't be reached.
    away: Option<SharedString>,
    /// A press on its way.
    sending: bool,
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

    fn missed(&mut self, error: &Error, client: &BoxClient, title: &'static str) {
        if matches!(error, Error::NotRunning(_) | Error::Unreachable(_)) {
            self.away = Some(if client.here() { "Kuvo isn’t answering".into() } else { format!("{} is offline", client.describe()).into() });
        } else {
            self.problem = Some((title.into(), Some(kuvo_box::accounts::said(error))));
        }
    }
}

impl ModelPicker {
    /// The line, from a box that has it. It takes its room from the start, so nothing moves as
    /// it's read; without words until then.
    pub(super) fn follow_look(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.client.clone().filter(|client| client.advertises(look::FEATURE)) else { return };
        let (wake, woken) = async_channel::bounded::<()>(1);
        self.look = Some(Looking { told: None, opened: None, problem: None, away: None, sending: false, wake });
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
            Err(error) => looking.missed(&error, client, "Couldn’t check"),
        }
        let opened = opened_with.or(looking.opened).unwrap_or_default();
        let busy = looking.told.as_ref().is_some_and(|(look, _)| {
            look.agents.values().chain(&look.others).chain(&look.all).any(|lines| lines.shown(opened).tone == Tone::Busy)
        });
        cx.notify();
        busy
    }

    /// The line of the list on screen, and whose models it's about (none: every agent's).
    fn lines_shown(&self) -> Option<(&Lines, Option<String>)> {
        let (look, _) = self.look.as_ref()?.told.as_ref()?;
        let Shown::Rail(rail) = self.shown else { return Some((look.all.as_ref()?, None)) };
        if !self.query.trim().is_empty() {
            return Some((look.all.as_ref()?, None));
        }
        let account = self.account_shown(rail).map(|account| &account.provider);
        let entry = self.catalog.entries.iter().find(|entry| entry.rail == rail && account.is_none_or(|account| &entry.provider == account))?;
        let provider = entry.provider.to_string();
        let lines = match look.agents.get(&provider) {
            Some(lines) => lines,
            // (An agent's account its box says nothing of, or a provider OpenCode lists.)
            None if entry.agent => return None,
            None => look.others.as_ref()?,
        };
        Some((lines, Some(provider)))
    }

    /// Whether a model was listed for the first time since this picker opened.
    pub(super) fn is_new(&self, provider: &str, id: &str) -> bool {
        let Some(looking) = &self.look else { return false };
        let (Some((look, _)), Some(opened)) = (&looking.told, looking.opened) else { return false };
        look.new.iter().any(|new| new.at > opened && new.provider_id == provider && new.id == id)
    }

    pub(super) fn look_line(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let looking = self.look.as_ref()?;
        let shown = self.lines_shown();
        let line = |title: SharedString| PickerLine::new("model-look", title, "Look for New Models");
        let (drawn, action) = if let Some(away) = &looking.away {
            let listed = shown.as_ref().zip(looking.now()).and_then(|((lines, _), now)| kuvo_box::display_words::age_in_words(lines.rest.since?, now));
            (line(away.clone()).tone(LineTone::Warning).detail(listed.map(|ago| format!("List from {ago}"))), None)
        } else if let Some((title, why)) = &looking.problem {
            (line(title.clone()).tone(LineTone::Warning).detail(why.clone()), None)
        } else if let Some(((lines, _), now)) = shown.as_ref().zip(looking.now()) {
            let said = lines.shown(looking.opened.unwrap_or_default());
            let (title, detail) = said.words(now);
            let tone = match said.tone {
                Tone::Quiet => LineTone::Quiet,
                Tone::Plain => LineTone::Plain,
                Tone::Warning => LineTone::Warning,
                Tone::Busy => LineTone::Busy,
            };
            (line(title.into()).tone(tone).detail(detail), said.action.clone())
        } else {
            (line("".into()), None)
        };
        let drawn = match action.filter(|action| matches!(action.id.as_str(), "update" | "updateAll" | "getEarly") && !looking.sending) {
            Some(action) => drawn.action(action.label, cx.listener(move |this, _, _, cx| this.update_agents(action.id == "getEarly", action.providers.clone(), cx))),
            None => drawn,
        };
        let asks = (shown.is_some() || looking.away.is_some()) && !looking.sending;
        let provider = shown.and_then(|(_, provider)| provider);
        let drawn = if asks { drawn.on_refresh(cx.listener(move |this, _, _, cx| this.look_again(provider.clone(), cx))) } else { drawn };
        Some(drawn.into_any_element())
    }

    fn look_again(&mut self, provider: Option<String>, cx: &mut Context<Self>) {
        self.press(cx, "Couldn’t check", move |client| client.look_for_models(provider.as_deref()).map(Some));
    }

    fn update_agents(&mut self, early: bool, providers: Vec<String>, cx: &mut Context<Self>) {
        self.press(cx, "Update didn’t start", move |client| {
            for provider in &providers {
                if early { client.early_versions(provider, "get")? } else { client.update_agent(provider)? }
            }
            Ok(None)
        });
    }

    fn press(&mut self, cx: &mut Context<Self>, failed: &'static str, send: impl FnOnce(&BoxClient) -> Result<Option<Look>> + Send + 'static) {
        let (Some(client), Some(looking)) = (self.client.clone(), self.look.as_mut()) else { return };
        if looking.sending {
            return;
        }
        looking.sending = true;
        looking.problem = None;
        let sent = client.clone();
        let sending = cx.background_spawn(async move { send(&sent) });
        cx.spawn(async move |this, cx| {
            let answer = sending.await;
            this.update(cx, |this, cx| {
                let Some(looking) = this.look.as_mut() else { return };
                looking.sending = false;
                match answer {
                    Ok(Some(look)) => looking.take(look),
                    Ok(None) => looking.away = None,
                    Err(error) => looking.missed(&error, &client, failed),
                }
                // (Read again: what's under way is followed from here.)
                looking.wake.try_send(()).ok();
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }
}
