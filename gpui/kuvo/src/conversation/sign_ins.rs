//! A failed call names an integration. Only its current sign-in row can offer a way in.
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{Context, IntoElement, SharedString, Subscription, Task, Window};
use kuvo_box::{BoxClient, marketplace::MarketItem};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, TextRow, TypeSize, chat_list::ChatListState, theme::space};

use super::{ConversationView, entries};

pub(crate) struct OpenIntegration {
    pub id: String,
    pub computer: String,
}

impl gpui::EventEmitter<OpenIntegration> for ConversationView {}

/// A service's latest call that failed: which, and its step.
pub(super) struct Failed {
    pub call: String,
    pub at: String,
}

struct Offer {
    line: String,
    computer: String,
}

struct Check {
    offer: Option<Offer>,
    _read: Task<()>,
    _activation: Subscription,
}

impl Check {
    fn new(client: BoxClient, id: String, on: Option<String>, list: ChatListState, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let read = move |cx: &mut Context<Self>| {
            let (client, id, on, list) = (client.clone(), id.clone(), on.clone(), list.clone());
            cx.spawn(async move |state, cx| {
                let computer = match on {
                    Some(key) => key,
                    None => {
                        let here = client.clone();
                        let computers = cx.background_executor().spawn(async move { here.computers() }).await;
                        let Some(row) = computers.ok().into_iter().flatten().find(|row| row.here) else { return };
                        row.key
                    }
                };
                if computer.is_empty() { return; }
                loop {
                    let (client, app, key) = (client.clone(), id.clone(), computer.clone());
                    let answer = cx.background_executor().spawn(async move { client.marketplace_app_on(&app, Some(&key)) }).await;
                    let Ok(details) = answer else { return };
                    if let Some(ms) = details.read_again_in {
                        cx.background_executor().timer(Duration::from_millis(ms.clamp(500, 30_000))).await;
                        continue;
                    }
                    if let Some(offer) = offer(&details.item, &id, computer) {
                        state.update(cx, |state, cx| {
                            state.offer = Some(offer);
                            list.remeasure();
                            cx.notify();
                        }).ok();
                    }
                    return;
                }
            })
        };
        let task = read(cx);
        let activation = cx.observe_window_activation(window, move |this, window, cx| {
            if window.is_window_active() {
                this.offer = None;
                this._read = read(cx);
                cx.notify();
            }
        });
        Self { offer: None, _read: task, _activation: activation }
    }
}

fn offer(item: &MarketItem, id: &str, computer: String) -> Option<Offer> {
    if item.id != id { return None; }
    let row = item.sign_ins.iter().find(|row| row.computer == computer && row.focus && !row.removed_here)?;
    let action = match row.state.as_str() {
        "not-signed-in" => "sign-in",
        "refused" => "try-again",
        _ => return None,
    };
    if !row.action(action)?.enabled { return None; }
    Some(Offer { line: format!("Sign in here to use {} on {}.", item.title, row.name), computer })
}

impl ConversationView {
    /// Share one read across repeated calls. Leaving the conversation drops the
    /// window state, so coming back from the sheet always checks again.
    pub(super) fn sign_ins(&self, window: &mut Window, cx: &mut Context<Self>) -> Option<entries::SignIns> {
        if self.problem.is_some() || self.away.is_some() || self.failed_integrations.is_empty() {
            return None;
        }
        let mut offers = HashMap::new();
        for (id, Failed { call, at }) in &self.failed_integrations {
            let key = SharedString::from(format!("sign-in-{:?}", (cx.entity_id(), id, call)));
            let state = window.use_keyed_state(key, cx, |window, cx| {
                Check::new(self.nearest.clone(), id.clone(), self.edit_computer.clone(), self.list.clone(), window, cx)
            });
            if state.read(cx).offer.is_some() {
                offers.insert(id.clone(), (state, at.clone()));
            }
        }
        if offers.is_empty() { return None; }
        let view = cx.weak_entity();
        // (Each step has a row in a session: the service is offered once, under the latest.)
        let once = self.bot.is_none();
        Some(Rc::new(move |id, key, cx| {
            let (check, at) = offers.get(id)?;
            if once && at != key { return None; }
            let offer = check.read(cx).offer.as_ref()?;
            let (id, computer, view) = (id.to_owned(), offer.computer.clone(), view.clone());
            let button = Button::new(SharedString::from(format!("integration-sign-in-{key}")), "Sign In")
                .size(ButtonSize::Small)
                .on_click(move |_, _, cx| {
                    view.update(cx, |_, cx| cx.emit(OpenIntegration { id: id.clone(), computer: computer.clone() })).ok();
                });
            Some(TextRow::wrapping(SharedString::from(format!("integration-line-{key}")), offer.line.clone())
                .hug().gap(space::S2).text_size(TypeSize::Small).text_color(cx.theme().colors.text_muted)
                .trailing(button).into_any_element())
        }))
    }
}
