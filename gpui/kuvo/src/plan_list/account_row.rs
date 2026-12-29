//! One account signed in to again at its own row in Accounts: what's going on stands where its
//! button was, and what's asked for opens in the small card beside it.

use gpui::{App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Window, div, px};
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconSize, StyledType as _, TypeSize, menu::OwnTrigger, small::spinner, theme::space};

use super::card::Card;
use super::sign_ins::{Now, SignIns};
use super::{PlanList, tile_name};

/// Nothing goes on there any more: the row is as it was, or as its computer says by now.
pub struct Over;

pub struct AccountRow {
    list: Entity<PlanList>,
    sign_ins: Entity<SignIns>,
    key: String,
    _watch: [Subscription; 2],
}

impl EventEmitter<Over> for AccountRow {}

impl AccountRow {
    /// Signs in to the account `key` there.
    pub fn new(sign_ins: Entity<SignIns>, key: String, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| PlanList::of_one(sign_ins.clone(), cx));
        let watch = [
            cx.observe(&sign_ins, |this: &mut Self, sign_ins, cx| {
                if matches!(sign_ins.read(cx).now_of(&this.key, cx), Now::Out { .. } | Now::Unknown | Now::In) {
                    cx.emit(Over);
                }
                cx.notify();
            }),
            cx.observe(&list, |_, _, cx| cx.notify()),
        ];
        list.update(cx, |list, cx| list.sign_in(&key, cx));
        Self { list, sign_ins, key, _watch: watch }
    }

    /// Whether its account is signed in to by now.
    pub fn is_in(&self, cx: &App) -> bool {
        matches!(self.sign_ins.read(cx).now_of(&self.key, cx), Now::In)
    }

    pub fn list(&self) -> &Entity<PlanList> {
        &self.list
    }
}

impl Render for AccountRow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let now = self.sign_ins.read(cx).now_of(&self.key, cx);
        let (name, trigger) = (tile_name(&self.key), OwnTrigger::new());
        let key = self.key.clone();
        self.list.update(cx, |list, cx| {
            // (Its row says why it stopped: the card doesn't say it again.)
            let card = (!matches!(now, Now::Stopped { .. })).then(|| list.card_beside(&name, &trigger, window, cx)).flatten();
            let words = |words: SharedString| div().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).child(words);
            let row = div().flex().items_center().gap(space::S2);
            let again = |label: &'static str| Button::new("account-row-go", label).size(ButtonSize::Row);
            let row = match now {
                Now::Stopped { why, .. } => {
                    let key = key.clone();
                    row.child(words(why.into()).max_w(px(280.))).child(again("Try Again").primary().on_click(cx.listener(move |list, _, _, cx| list.sign_in(&key, cx))))
                }
                // (What it asks for was put away.)
                Now::Asks { says, .. } if card.is_none() => {
                    let key = key.clone();
                    row.child(words(says)).child(again("Continue").on_click(cx.listener(move |list, _, _, cx| list.open_card(Card::account(&key), cx))))
                }
                Now::Coming { .. } | Now::Browser { .. } | Now::Asks { .. } => {
                    let (says, cancels) = match now {
                        Now::Coming { cancels } => (if cancels { "Installing…".into() } else { "Cancelling…".into() }, cancels),
                        Now::Browser { says, cancels } => (says, cancels),
                        Now::Asks { says, .. } => (says, true),
                        _ => (SharedString::default(), false),
                    };
                    let page = list.sign_ins.read(cx).page_buttons_of(&key, cx).into_iter().map(|button| button.ghost().size(ButtonSize::Row));
                    let stop = cancels.then(|| {
                        let key = key.clone();
                        Button::new("account-row-cancel", "Cancel").ghost().size(ButtonSize::Row).on_click(cx.listener(move |list, _, window, cx| {
                            list.sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&key, cx));
                            list.close_card_of(&key, window, cx);
                        }))
                    });
                    row.child(spinner("account-row-turns", IconSize::Nav, c.text_muted)).child(words(says)).children(page).children(stop)
                }
                Now::In | Now::Out { .. } | Now::Unknown => row,
            };
            let body = div().relative().debug_selector(|| "account-row".into()).child(trigger.around(row)).children(card);
            list.held(body, None, window, cx)
        })
    }
}
