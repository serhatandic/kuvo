//! The small card beside a plan, for what its sign-in wants here: a key, a code, or which way in.
//! A maker's plans and regions are chosen in it, and every other provider is found in it. What
//! goes on in the browser alone never opens one.

use gpui::{
    AnyElement, AppContext as _, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_ui::{
    ActiveTheme as _, Button, ButtonSize, Icon, IconName, IconSize, PickerItem, PickerList, Raised as _, SearchField, Segment, Segmented, StyledType as _, TextField, TypeSize,
    anchor::{Placement, Popover},
    menu::OwnTrigger,
    small::spinner,
    text_field::{PastEdge, TextFieldEvent},
    theme::space,
};

use crate::settings::sign_in;

use super::sign_ins::{Keyed, Maker, Now, Row, mark};
use super::{PlanList, tile_name};

/// What's called every provider that has no place of its own.
pub(super) const OTHERS: &str = "Another provider";
pub(super) const WIDTH: f32 = 372.;
/// How many of the other providers are listed before some are typed for.
const LISTED: usize = 6;

pub(super) struct Card {
    /// The name of the tile or chip it opens from.
    beside: SharedString,
    of: Of,
}

enum Of {
    /// One account's sign-in, by its key.
    Account(String),
    /// A maker's plan: which of its ways in, by its account's key.
    Maker { id: String, way: String },
    /// Every other provider, the one picked of them, and which of those listed Return takes.
    Others { search: Entity<TextField>, picked: Option<String>, at: usize, _heard: [Subscription; 2] },
}

impl Card {
    pub fn account(key: &str) -> Self {
        Self { beside: tile_name(key), of: Of::Account(key.to_owned()) }
    }

    /// The account whose sign-in it holds.
    fn key(&self) -> Option<&str> {
        match &self.of {
            Of::Account(key) | Of::Maker { way: key, .. } => Some(key),
            Of::Others { picked, .. } => picked.as_deref(),
        }
    }

    pub fn is_of(&self, key: &str) -> bool {
        self.key() == Some(key)
    }
}

impl PlanList {
    pub(super) fn open_card(&mut self, card: Card, cx: &mut Context<Self>) {
        // (From here the field in it takes the keyboard.)
        self.wants_focus = Some(self.focus.clone());
        if let Some(key) = card.key().map(str::to_owned) {
            self.begin(&key);
            self.sign_ins.update(cx, |sign_ins, cx| sign_ins.take_keyboard(&key, cx));
        }
        self.card = Some(card);
        cx.notify();
    }

    pub fn close_card(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.put_away(window.last_input_was_keyboard(), cx);
    }

    /// Puts it away. A sign-in that only waited for something typed in it goes with it; one that
    /// goes on elsewhere (an install, a page in the browser) goes on.
    pub fn put_away(&mut self, by_keys: bool, cx: &mut Context<Self>) {
        let Some(card) = self.card.take() else { return };
        if let Some(key) = card.key() {
            let only_here = self.sign_ins.read(cx).row_of(key, cx).is_some_and(|row| matches!(row.now, Now::Asks { browser: false, .. } | Now::Stopped { .. }));
            if only_here {
                let key = key.to_owned();
                self.sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&key, cx));
            }
        }
        // (To what it opened from, where that's seen to have the keyboard: after a click Return is the way on.)
        self.wants_focus = Some(if by_keys { self.place_of(&card.beside, cx) } else { self.focus.clone() });
        cx.notify();
    }

    pub fn close_card_of(&mut self, key: &str, window: &Window, cx: &mut Context<Self>) {
        if self.card.as_ref().is_some_and(|card| card.is_of(key)) {
            self.close_card(window, cx);
        }
    }

    /// What the sign-ins ask for is shown as it comes, once each, where nothing else is open; what's
    /// signed in or given up is put away.
    pub fn follow_cards(&mut self, cx: &mut Context<Self>) {
        let sign_ins = self.sign_ins.read(cx);
        let mut asking = sign_ins.asking(cx);
        asking.retain(|key| self.begun.as_ref().is_none_or(|begun| begun.contains(key)));
        let over = self.card.as_ref().and_then(Card::key).is_some_and(|key| {
            sign_ins.row_of(key, cx).is_none_or(|row| matches!(row.now, Now::In) || (self.asked.contains(key) && matches!(row.now, Now::Out { .. })))
        });
        if over && self.card.take().is_some() {
            self.wants_focus = Some(self.focus.clone());
        }
        let keyed = sign_ins.keyed();
        self.asked.retain(|key| asking.contains(key));
        for key in asking {
            if !self.asked.insert(key.clone()) || self.card.is_some() {
                continue;
            }
            // (Beside one account there's no chip of its maker to open from.)
            let maker = keyed.makers.iter().find(|maker| !self.of_one && maker.ways.iter().any(|way| way.key == key));
            let card = match maker {
                Some(maker) => Card { beside: maker_name(&maker.id), of: Of::Maker { id: maker.id.clone(), way: key } },
                None => Card::account(&key),
            };
            self.open_card(card, cx);
        }
    }

    /// A maker's chip pressed: its key is asked for, or its card put away again.
    pub fn open_maker(&mut self, id: &str, by_keys: bool, cx: &mut Context<Self>) {
        if self.is_beside(&maker_name(id)) {
            return self.put_away(by_keys, cx);
        }
        let keyed = self.sign_ins.read(cx).keyed();
        let Some(maker) = keyed.makers.iter().find(|maker| maker.id == id) else { return };
        let sign_ins = self.sign_ins.read(cx);
        // (The one in use, or on its way, else its first.)
        let way = maker.ways.iter().find(|way| sign_ins.in_use(&way.key)).or(maker.ways.first());
        let Some(way) = way.map(|way| way.key.clone()) else { return };
        let starts = !sign_ins.in_use(&way);
        self.open_card(Card { beside: maker_name(id), of: Of::Maker { id: id.to_owned(), way: way.clone() } }, cx);
        if starts {
            self.sign_in(&way, cx);
        }
    }

    /// What a press on a maker's chip, or on Another provider, does (shots and tests).
    #[cfg(feature = "stand-in")]
    pub fn press_maker(&mut self, id: &str, cx: &mut Context<Self>) {
        self.open_maker(id, true, cx);
    }

    /// The keys of those listed there now (tests).
    #[cfg(feature = "stand-in")]
    pub fn others_found(&self, cx: &gpui::App) -> Vec<String> {
        self.found(cx).into_iter().take(LISTED).map(|(key, ..)| key).collect()
    }

    #[cfg(feature = "stand-in")]
    pub fn press_others(&mut self, cx: &mut Context<Self>) {
        self.open_other(None, true, cx);
    }

    /// Another of its plans or regions.
    fn pick_way(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(Card { of: Of::Maker { way, .. }, .. }) = &mut self.card else { return };
        let was = std::mem::replace(way, key.to_owned());
        if was == key {
            return;
        }
        let key = key.to_owned();
        self.wants_focus = Some(self.focus.clone());
        self.begin(&key);
        let from = self.focus.clone();
        self.sign_ins.update(cx, |sign_ins, cx| {
            if sign_ins.is_in(&key) {
                sign_ins.cancel(&was, cx);
            } else {
                sign_ins.instead(&was, &key, from, cx);
            }
        });
        cx.notify();
    }

    /// The list of every other provider, or one of them that's in use; or its card put away again.
    pub fn open_other(&mut self, picked: Option<String>, by_keys: bool, cx: &mut Context<Self>) {
        let beside = picked.as_deref().map_or_else(|| "opening-others".into(), tile_name);
        if self.is_beside(&beside) {
            return self.put_away(by_keys, cx);
        }
        let search = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search"));
        let typed = cx.subscribe(&search, |this, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => {
                let at = this.other_at().unwrap_or(0);
                if let Some((key, ..)) = this.found(cx).into_iter().take(LISTED).nth(at) {
                    this.pick_other(Some(key), cx);
                }
            }
            TextFieldEvent::Changed => this.point_at_other(0, cx),
            TextFieldEvent::Cancel => this.put_away(true, cx),
        });
        let walks = cx.subscribe(&search, |this, _, edge: &PastEdge, cx| {
            let count = this.found(cx).len().min(LISTED);
            let Some(at) = this.other_at().filter(|_| count > 0) else { return };
            let to = match edge {
                PastEdge::Up => at + count - 1,
                PastEdge::Down => at + 1,
            };
            this.point_at_other(to % count, cx);
        });
        let search_first = picked.is_none().then(|| search.focus_handle(cx));
        self.open_card(Card { beside, of: Of::Others { search, picked, at: 0, _heard: [typed, walks] } }, cx);
        if search_first.is_some() {
            self.wants_focus = search_first;
        }
    }

    /// Which of those listed Return takes.
    fn other_at(&self) -> Option<usize> {
        match &self.card.as_ref()?.of {
            Of::Others { at, picked: None, .. } => Some(*at),
            _ => None,
        }
    }

    fn point_at_other(&mut self, to: usize, cx: &mut Context<Self>) {
        if let Some(Card { of: Of::Others { at, .. }, .. }) = &mut self.card {
            *at = to;
            cx.notify();
        }
    }

    /// One of them, or back to the list.
    fn pick_other(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        let Some(Card { of: Of::Others { picked, search, .. }, .. }) = &mut self.card else { return };
        let was = std::mem::replace(picked, key.clone());
        self.wants_focus = Some(if key.is_some() { self.focus.clone() } else { search.focus_handle(cx) });
        if let Some(key) = &key {
            self.begin(key);
        }
        let from = self.focus.clone();
        self.sign_ins.update(cx, |sign_ins, cx| {
            if let Some(was) = was.filter(|was| !sign_ins.is_in(was)) {
                sign_ins.cancel(&was, cx);
            }
            if let Some(key) = key.filter(|key| !sign_ins.in_use(key)) {
                sign_ins.act_from(&key, from, cx);
            }
        });
        cx.notify();
    }

    /// The other providers what's typed names, by their name or what else they're known as.
    fn found(&self, cx: &gpui::App) -> Vec<(String, String, SharedString)> {
        let Some(Card { of: Of::Others { search, .. }, .. }) = &self.card else { return Vec::new() };
        let typed = search.read(cx).text().trim().to_lowercase();
        let Keyed { others, .. } = self.sign_ins.read(cx).keyed();
        others.into_iter().filter(|(_, id, name)| typed.is_empty() || name.to_lowercase().contains(&typed) || kuvo_box::welcome::known_as(id).iter().any(|word| word.contains(&typed))).collect()
    }

    /// Whether the card open now opened from the thing called `name`.
    fn is_beside(&self, name: &SharedString) -> bool {
        self.card.as_ref().is_some_and(|card| card.beside == *name)
    }

    /// The card, where `name` is what it opens from: `trigger`, whose presses are its own.
    pub fn card_beside(&mut self, name: &SharedString, trigger: &OwnTrigger, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let card = self.card.as_ref().filter(|card| card.beside == *name)?;
        let named = |row: &Row| SharedString::from(format!("{}, {}", row.name, row.under()));
        let (named, inside) = match &card.of {
            // (Whose it is stands on its tile, right beside it.)
            Of::Account(key) => {
                let row = self.sign_ins.read(cx).row_of(key, cx)?;
                (named(&row), vec![self.body(row, cx)])
            }
            Of::Maker { id, way } => {
                let keyed = self.sign_ins.read(cx).keyed();
                let maker = keyed.makers.iter().find(|maker| maker.id == *id)?;
                let row = self.sign_ins.read(cx).row_of(way, cx)?;
                let row = Row { name: maker.name.clone(), ..row };
                let mut inside = vec![self.whose(&row, self.regions(maker, way, cx), None, cx)];
                inside.extend(self.kinds(maker, way, cx));
                let named = named(&row);
                inside.push(self.body(row, cx));
                (named, inside)
            }
            Of::Others { picked: Some(key), .. } => {
                let row = self.sign_ins.read(cx).row_of(key, cx)?;
                let back = (card.beside == "opening-others").then(|| {
                    Button::icon_only("opening-card-back", IconName::ChevronLeft, "Back").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.pick_other(None, cx)))
                });
                let whose = back.map(|back| self.whose(&row, None, Some(back), cx));
                (named(&row), whose.into_iter().chain([self.body(row, cx)]).collect())
            }
            Of::Others { search, picked: None, .. } => {
                let search = search.clone();
                (OTHERS.into(), vec![self.list(&search, cx)])
            }
        };
        let list = matches!(card.of, Of::Others { picked: None, .. });
        // (What's typed in a password's field goes to it alone; anywhere else puts the card away.)
        let shell = div()
            .id("opening-card")
            .debug_selector(|| "opening-card".into())
            .role(gpui::Role::Group)
            .aria_label(named)
            .occlude()
            .w(px(WIDTH))
            .max_w(window.viewport_size().width - px(16.))
            .popover_shell(cx)
            .p(if list { px(0.) } else { px(14.) })
            .flex()
            .flex_col()
            .gap(space::S3)
            .on_mouse_down_out(trigger.outside(cx.listener(|this, _, window, cx| this.close_card(window, cx))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .children(inside);
        Some(Popover::new(SharedString::from(format!("opening-card-{name}")), Placement::below(), shell).into_any_element())
    }

    /// Whose it is, what runs it, and where it's sold in several regions, which of them.
    fn whose(&self, row: &Row, end: Option<AnyElement>, back: Option<Button>, cx: &mut Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .flex()
            .items_center()
            .gap(px(11.))
            .children(back)
            .child(mark(row.agent, &row.id).size(px(20.)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).truncate().child(row.name.clone()))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).truncate().child(format!("Runs in {}", row.runs))),
            )
            .children(end)
            .into_any_element()
    }

    fn regions(&self, maker: &Maker, way: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = maker.ways.iter().find(|one| one.key == way)?;
        let ways: Vec<_> = maker.ways.iter().filter(|one| one.kind == now.kind).collect();
        let segments = ways.iter().map(|one| (one.region.clone().unwrap_or_default(), one.key.clone(), one.key == way));
        (ways.len() > 1).then(|| self.one_of("opening-region", segments, cx))
    }

    fn kinds(&self, maker: &Maker, way: &str, cx: &mut Context<Self>) -> Option<AnyElement> {
        let now = maker.ways.iter().find(|one| one.key == way)?;
        let mut kinds: Vec<&'static str> = maker.ways.iter().map(|one| one.kind).collect();
        kinds.dedup();
        if kinds.len() < 2 {
            return None;
        }
        // (In the region it's in now, where that kind is sold there.)
        let segments = kinds.into_iter().filter_map(|kind| {
            let of = |region: bool| maker.ways.iter().find(|one| one.kind == kind && (!region || one.region == now.region));
            Some((kind.to_owned(), of(true).or_else(|| of(false))?.key.clone(), kind == now.kind))
        });
        Some(self.one_of("opening-kind", segments, cx))
    }

    fn one_of(&self, id: &'static str, of: impl Iterator<Item = (String, String, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let segments = of.map(|(label, key, on)| Segment::new(label).selected(on).on_click(cx.listener(move |this, _, _, cx| this.pick_way(&key, cx))));
        div().flex_none().child(segments.fold(Segmented::new(id).small(), Segmented::segment)).into_any_element()
    }

    /// How its sign-in goes, or what it wants.
    fn body(&self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let line = |start: AnyElement, words: SharedString| div().min_h(px(32.)).flex().items_center().gap(px(9.)).text_ui(TypeSize::Small).text_color(c.text_muted).child(start).child(div().flex_1().min_w_0().child(words));
        let turns = || spinner("opening-card-turns", IconSize::Nav, c.text_muted).into_any_element();
        let key = row.key.clone();
        let stop = Button::new("opening-card-cancel", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| {
            this.sign_ins.update(cx, |sign_ins, cx| sign_ins.cancel(&key, cx));
            this.close_card(window, cx);
        }));
        let under = row.under();
        match row.now {
            Now::Asks { sheet, .. } => sheet.into_any_element(),
            Now::Coming { cancels } | Now::Browser { cancels, .. } => line(turns(), under).when(cancels, |line| line.child(stop)).into_any_element(),
            Now::In => line(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element(), "Signed in".into()).into_any_element(),
            Now::Stopped { why, .. } => {
                let key = row.key.clone();
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .child(kuvo_ui::Notice::said("opening-card-why", kuvo_ui::Tone::Error, why))
                    .child(div().flex().justify_end().child(Button::new("opening-card-again", "Try Again").primary().on_click(cx.listener(move |this, _, _, cx| this.sign_in(&key, cx)))))
                    .into_any_element()
            }
            Now::Unknown | Now::Out { .. } => {
                let says = match row.now {
                    Now::Out { says: Some(says), .. } => says,
                    _ => "It can’t be signed in to from here.".into(),
                };
                div().text_ui(TypeSize::Small).text_color(c.text_muted).child(says).into_any_element()
            }
        }
    }

    fn list(&self, search: &Entity<TextField>, cx: &mut Context<Self>) -> AnyElement {
        let found = self.found(cx);
        let more = found.len().saturating_sub(LISTED);
        let items: Vec<PickerItem> = found
            .into_iter()
            .take(LISTED)
            .enumerate()
            .map(|(ix, (key, id, name))| {
                let picked = key.clone();
                PickerItem::new(SharedString::from(format!("opening-other-{key}")), name)
                    .leading(mark(false, &id).size(px(16.)))
                    .trailing(kuvo_ui::OpensMark::new())
                    .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                        if *over {
                            this.point_at_other(ix, cx);
                        }
                    }))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_other(Some(picked.clone()), cx)))
            })
            .collect();
        let muted = cx.theme().colors.text_muted;
        PickerList::new("opening-other-list")
            .inline()
            .spoken(OTHERS)
            .highlighted(self.other_at())
            .max_height(kuvo_ui::theme::scaled(px(LISTED as f32 * 30. + 12.)))
            .search(SearchField::new("opening-other-search", search))
            .items(items)
            .empty("Nothing found.")
            .when(more > 0, |list| list.footer(div().px(space::S3).py(space::S2).text_ui(TypeSize::Small).text_color(muted).child(sign_in::found_by_typing(more))))
            .into_any_element()
    }
}

pub fn maker_name(id: &str) -> SharedString {
    format!("opening-maker-{id}").into()
}
