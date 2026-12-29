//! The plans on the page of a computer where no agent can work yet: those you use on your other
//! computers, and a way to every other. They stay where they are once one is signed in to, and say
//! what can be done there now.

use gpui::{AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _, Render, SharedString, Styled as _, Subscription, Task, Window, div, px};
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, ListHeader, PlanChip, PlanTile, StyledType as _, TypeSize, plan_tile, theme::{scaled, space}};

use kuvo_box::follow::Followed;

use super::PlanList;
use super::sign_ins::{Now, Row, SignIns};
use crate::settings::layout::EVERY_ACCOUNT;

/// What it asks of whoever holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Asks {
    /// Every plan, over the app.
    More,
    NewSession,
    NewBot,
    /// An agent was signed in to, or out of: what the computer says of itself is read again.
    ReadAgain,
}

pub struct ComputerPlans {
    list: Entity<PlanList>,
    sign_ins: Entity<SignIns>,
    /// The computer's name, as its page says it.
    name: SharedString,
    /// The plans shown, by their keys, once that's known. Those there keep their places.
    shown: Vec<String>,
    signed_in: Vec<String>,
    /// Your accounts on all your computers, followed from this one until it knows which to show.
    late: Option<Task<()>>,
    _watch: [Subscription; 2],
}

impl EventEmitter<Asks> for ComputerPlans {}

impl ComputerPlans {
    pub fn new(sign_ins: Entity<SignIns>, name: SharedString, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| PlanList::in_app(sign_ins.clone(), cx));
        let watch = [
            cx.observe(&sign_ins, |this: &mut Self, _, cx| {
                this.follow(cx);
                cx.notify();
            }),
            cx.observe(&list, |_, _, cx| cx.notify()),
        ];
        let mut plans = Self { list, sign_ins, name, shown: Vec::new(), signed_in: Vec::new(), late: None, _watch: watch };
        plans.signed_in = plans.sign_ins.read(cx).signed_in();
        plans.follow(cx);
        plans
    }

    pub fn list(&self) -> &Entity<PlanList> {
        &self.list
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let sign_ins = self.sign_ins.read(cx);
        if self.shown.is_empty() {
            self.shown = sign_ins.used_elsewhere(cx).unwrap_or_default();
        }
        if !self.shown.is_empty() {
            for key in sign_ins.in_use_now() {
                if !self.shown.contains(&key) {
                    self.shown.push(key);
                }
            }
        }
        let signed_in = sign_ins.signed_in();
        if sign_ins.known() && self.signed_in != signed_in {
            self.signed_in = signed_in;
            cx.emit(Asks::ReadAgain);
        }
        self.await_elsewhere(cx);
    }

    /// The computer doesn't know yet what you use on your others (it has just joined, or one of
    /// them is late): it tells Accounts as theirs arrive, and what it offers is read again then.
    fn await_elsewhere(&mut self, cx: &mut Context<Self>) {
        let Some(client) = self.sign_ins.read(cx).awaits_elsewhere().cloned() else {
            self.late = None;
            return;
        };
        if self.late.is_some() {
            return;
        }
        self.late = Some(cx.spawn(async move |this, cx| {
            let follow = client.follow_settings_page(EVERY_ACCOUNT);
            while let Ok(told) = follow.updates().recv().await {
                // (Not reached, or refused: the follow asks again by itself.)
                if matches!(told, Followed::Failed(_)) {
                    continue;
                }
                if this.update(cx, |this, cx| this.sign_ins.update(cx, |sign_ins, cx| sign_ins.read(cx))).is_err() {
                    break;
                }
            }
        }));
    }

    /// The plans shown, as they stand (none: not known yet).
    pub fn rows(&self, cx: &gpui::App) -> Vec<Row> {
        let sign_ins = self.sign_ins.read(cx);
        let mut tiles = sign_ins.tiles(cx);
        self.shown.iter().filter_map(|key| sign_ins.row_of(key, cx).or_else(|| tiles.iter().position(|row| row.key == *key).map(|at| tiles.swap_remove(at)))).collect()
    }

    /// The line under its heading, and what can be done about it: what's wrong or going on first,
    /// then what comes next.
    fn says(&self, rows: &[Row], cx: &mut Context<Self>) -> (String, Vec<Button>) {
        let sign_ins = self.sign_ins.read(cx);
        if let Some(why) = sign_ins.trouble() {
            let again = sign_ins.trouble_action(cx).map(|label| {
                Button::new("computer-plans-again", label).ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                    this.sign_ins.update(cx, |sign_ins, cx| sign_ins.take_trouble_action(cx));
                }))
            });
            return (why, again.into_iter().collect());
        }
        if let Some(row) = rows.iter().find(|row| matches!(row.now, Now::Browser { .. })) {
            let buttons = sign_ins.page_buttons_of(&row.key, cx).into_iter().map(|button| button.ghost().size(ButtonSize::Small));
            return (format!("Sign in to {} in your browser. There’s nothing to copy.", row.name), buttons.collect());
        }
        if let Some(why) = rows.iter().find_map(|row| match &row.now { Now::Stopped { why, .. } => Some(why.clone()), _ => None }) {
            return (why, Vec::new());
        }
        if rows.iter().any(|row| matches!(row.now, Now::In)) {
            let session = Button::new("computer-plans-session", "New Session").outlined().size(ButtonSize::Row).on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::NewSession)));
            let bot = Button::new("computer-plans-bot", "New Bot").primary().size(ButtonSize::Row).on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::NewBot)));
            return (format!("{} is ready to work.", self.name), vec![session, bot]);
        }
        ("Each computer has its own sign-ins. One is enough to start.".into(), Vec::new())
    }
}

impl Render for ComputerPlans {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let rows = self.rows(cx);
        let (words, buttons) = self.says(&rows, cx);
        let muted = cx.theme().colors.text_muted;
        self.list.update(cx, |list, cx| list.see_keyboard(&rows, window, cx));
        // (Which ones isn't known yet: their places, without a name.)
        let tiles: Vec<Vec<gpui::AnyElement>> = if rows.is_empty() {
            (0..2usize).map(|ix| vec![PlanTile::waiting(("computer-plans-waits", ix)).into_any_element()]).collect()
        } else {
            rows.iter().map(|row| self.list.update(cx, |list, cx| list.plan(row, window, cx))).collect()
        };
        let mut lines: Vec<gpui::Div> = Vec::new();
        for (ix, tile) in tiles.into_iter().enumerate() {
            let place = div().relative().flex_1().min_w_0().h(scaled(px(plan_tile::TILE))).children(tile);
            match lines.pop() {
                Some(line) if ix % 2 == 1 => lines.push(line.child(place)),
                before => {
                    lines.extend(before);
                    lines.push(div().flex().gap(px(14.)).child(place));
                }
            }
        }
        if rows.len().max(1) % 2 == 1 && !rows.is_empty() {
            let last = lines.pop().map(|line| line.child(div().flex_1().min_w_0()));
            lines.extend(last);
        }
        let more = PlanChip::new("computer-plans-more", "Another plan or key").on_click(cx.listener(|_, _, _, cx| cx.emit(Asks::More)));
        let heading = format!("Your agents on {}", self.sign_ins.read(cx).place());
        let body = div()
            .debug_selector(|| "computer-plans".into())
            .w_full()
            .flex()
            .flex_col()
            .child(ListHeader::new("computer-plans-title", heading))
            .child(
                div().min_h(px(32.)).mb(space::S2).flex().items_center().gap(space::S2)
                    .child(div().debug_selector(|| "computer-plans-says".into()).flex_1().min_w_0().text_ui(TypeSize::Small).text_color(muted).child(words))
                    .children(buttons.into_iter().map(|button| div().flex_none().child(button))),
            )
            .child(div().flex().flex_col().gap(px(10.)).children(lines))
            .child(div().flex().pt(px(14.)).pb(space::S6).child(more));
        self.list.update(cx, |list, cx| list.held(body, Some(2), window, cx))
    }
}
