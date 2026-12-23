//! What the field's text led to, under the field: one skill in full, several to choose from, a
//! service, a command, or nothing and what would work. The box looks and says all of it; this
//! draws it in the page, so nothing covers the link it came from.

use kuvo_box::marketplace::look::{Added, Kind, Look, Offer, Row};
use kuvo_ui::markdown::Markdown;
use kuvo_ui::small::Checkbox;
use kuvo_ui::{Card, LoadingRows};

use super::home::{Half, MarketEvent, TILE_LARGE, added, in_columns, row_shape, ruled};
use super::pages::notice;
use super::*;

/// A list this long gets a filter of its own.
const FILTERED_FROM: usize = 9;
/// Facts' names, in a column.
const FACT: f32 = 92.;

/// What the field's text led to, and what's been done with it.
pub(super) struct Found {
    /// The text it's for.
    text: String,
    look: Look,
    /// The skills ticked, by their place in the list.
    chosen: HashSet<usize>,
    filter: Entity<TextField>,
    /// One of the list's skills in full, over the list.
    read: Option<(usize, Reading<Offer>)>,
    adding: bool,
    added: Option<Added>,
    problem: Option<String>,
    /// The service or command added from here, by the name it got.
    done: Option<String>,
}

impl Found {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// The service or command this adds in place: one Kuvo doesn't know, and that isn't added yet.
    fn to_add(&self) -> Option<&str> {
        match self.look.kind {
            _ if self.done.is_some() => None,
            Kind::Service if self.look.app.is_none() => Some(&self.text),
            Kind::Command => Some(self.look.command.as_deref().unwrap_or(&self.text)),
            _ => None,
        }
    }

    pub(super) fn looking(&self) -> bool {
        self.look.kind == Kind::Looking
    }

    /// Before the field's words: what kind of thing they are.
    pub(super) fn field_mark(&self) -> IconName {
        match self.look.kind {
            Kind::Command => IconName::Terminal,
            _ if self.text.starts_with(['/', '~']) => IconName::Folder,
            _ => IconName::Link,
        }
    }

    /// The list's rows, by their place in it: the arrow keys' stops.
    pub(super) fn ids(&self) -> Vec<String> {
        if self.look.kind == Kind::Skills && self.read.is_none() { (0..self.look.skills.len()).map(|ix| ix.to_string()).collect() } else { Vec::new() }
    }

    /// Those the filter leaves.
    fn shown(&self, cx: &App) -> Vec<usize> {
        let words = self.filter.read(cx).text().trim().to_lowercase();
        self.look.skills.iter().enumerate().filter(|(_, offer)| words.is_empty() || format!("{}\n{}\n{}", offer.title, offer.name, offer.description).to_lowercase().contains(&words)).map(|(ix, _)| ix).collect()
    }

    /// The one skill it's about: what was found, or the one of a list being read.
    fn one(&self) -> Option<&Offer> {
        match &self.read {
            Some((_, Reading::Ready(offer))) => Some(offer),
            Some((ix, _)) => self.look.skills.get(*ix),
            None => self.look.skill.as_ref(),
        }
    }

    fn was_added(&self, offer: &Offer) -> bool {
        self.added.as_ref().is_some_and(|added| added.added.iter().any(|skill| skill.id == offer.name || Some(&skill.id) == offer.free.as_ref()))
    }
}

impl MarketplaceView {
    /// The box's first word on the text; what isn't known from the text alone it goes and looks for.
    pub(super) fn found(&mut self, text: String, look: Look, window: &mut Window, cx: &mut Context<Self>) {
        let goes = look.kind == Kind::Looking;
        let filter = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Filter"));
        cx.observe(&filter, |_, _, cx| cx.notify()).detach();
        self.home.cursor = None;
        self.home.found = Some(Found { text: text.clone(), look, chosen: HashSet::new(), filter, read: None, adding: false, added: None, problem: None, done: None });
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        if goes {
            self.go_look(text, window, cx);
        }
        self.resume_add(window, cx);
        cx.notify();
    }

    /// What's found is a service or a command to add: what that takes shows under it, now and when
    /// a page that was over it is left.
    pub(super) fn resume_add(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sheet.is_some() || self.import.is_some() || !self.looks() {
            return;
        }
        if let Some(text) = self.home.found.as_ref().and_then(Found::to_add).map(str::to_owned) {
            self.begin_add(&text, window, cx);
        }
    }

    /// Added from under the field: said there, with what's next.
    pub(super) fn added_here(&mut self, title: String) {
        if let Some(found) = &mut self.home.found {
            found.done = Some(title);
        }
    }

    fn go_look(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let asked = text.clone();
        let task = cx.background_executor().spawn(async move { client.market_look(&asked) });
        self.home.looking = Some(cx.spawn_in(window, async move |this, cx| {
            let look = task.await.unwrap_or_else(|error| Look::failed(&error));
            this.update_in(cx, |this, window, cx| {
                let Some(found) = this.home.found.as_mut().filter(|found| found.text == text) else { return };
                let until = look.until.filter(|_| look.kind == Kind::Wait);
                found.look = look;
                if let Some(until) = until {
                    this.look_at_time(text, until, window, cx);
                    // (Its row is in Yours by now, for when this is left.)
                    this.read_now(cx);
                }
                this.resume_add(window, cx);
                cx.notify();
            })
            .ok();
        }));
    }

    /// GitHub takes no more till `until`: looked at again then, with nothing to press.
    fn look_at_time(&mut self, text: String, until: f64, window: &mut Window, cx: &mut Context<Self>) {
        // (A second past it, and never at once: this computer's clock may be ahead of GitHub's.)
        let wait = Duration::from_millis((until - crate::time::now_ms()).clamp(4_000., 86_400_000.) as u64 + 1_000);
        self.home.looking = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(wait).await;
            this.update_in(cx, |this, window, cx| {
                if this.home.found.as_ref().is_some_and(|found| found.text == text) {
                    this.go_look(text, window, cx);
                }
            })
            .ok();
        }));
    }

    /// Lets go of a link GitHub makes Kuvo wait for: one of the rows', or the one in the field.
    pub(super) fn stop_looking(&mut self, row: Option<&Row>, cx: &mut Context<Self>) {
        let text = match row {
            Some(row) => row.look.clone(),
            None => self.home.found.as_ref().map(|found| found.text.clone()),
        };
        let Some(text) = text else { return };
        if row.is_none() {
            self.clear_field(cx);
        }
        self.problem = None;
        let client = self.client.clone();
        let task = cx.background_executor().spawn(async move { client.market_stop_looking(&text) });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                if let Err(error) = done {
                    this.problem = Some(kuvo_box::accounts::said(&error));
                }
                this.read_now(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn look_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &mut self.home.found else { return };
        let text = found.text.clone();
        found.look = Look { kind: Kind::Looking, title: text.clone(), line: "Looking again…".into(), ..Look::default() };
        self.go_look(text, window, cx);
        cx.notify();
    }

    /// Ticks one of the list, or takes its tick away.
    pub(super) fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(found) = self.home.found.as_mut().filter(|found| !found.adding) else { return };
        let Some(ix) = id.parse::<usize>().ok().filter(|ix| found.look.skills.get(*ix).is_some_and(Offer::can_add)) else { return };
        if !found.chosen.remove(&ix) {
            found.chosen.insert(ix);
        }
        found.added = None;
        cx.notify();
    }

    fn choose_all(&mut self, on: bool, cx: &mut Context<Self>) {
        let Some(shown) = self.home.found.as_ref().map(|found| found.shown(cx)) else { return };
        let Some(found) = self.home.found.as_mut().filter(|found| !found.adding) else { return };
        for ix in shown.into_iter().filter(|ix| found.look.skills[*ix].can_add()).collect::<Vec<_>>() {
            if on { found.chosen.insert(ix); } else { found.chosen.remove(&ix); }
        }
        found.added = None;
        cx.notify();
    }

    /// One of the list in full. Its SKILL.md is read then: a list of many doesn't bring them all.
    pub(super) fn read_offer(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &mut self.home.found else { return };
        let Some((ix, offer)) = id.parse::<usize>().ok().and_then(|ix| found.look.skills.get(ix).cloned().map(|offer| (ix, offer))) else { return };
        let client = self.client.clone();
        found.read = Some((ix, Reading::NotYet));
        let task = cx.background_executor().spawn(async move { client.market_read(&offer) });
        cx.spawn_in(window, async move |this, cx| {
            let read = task.await;
            this.update(cx, |this, cx| {
                let Some(found) = &mut this.home.found else { return };
                let Some((at, reading)) = found.read.as_mut().filter(|(at, _)| *at == ix) else { return };
                *reading = match read {
                    Ok(Look { skill: Some(mut offer), .. }) => {
                        // (Its name here was given for the whole list: two of it never get the same.)
                        let listed = &found.look.skills[*at];
                        offer.free.clone_from(&listed.free);
                        offer.clash.clone_from(&listed.clash);
                        offer.installed.clone_from(&listed.installed);
                        Reading::Ready(offer)
                    }
                    Ok(look) => Reading::Failed(look.line),
                    Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
                };
                cx.notify();
            })
            .ok();
        })
        .detach();
        self.page_scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// Back from one skill to its list, as it was left. Whether there was one to go back from.
    pub(super) fn close_read(&mut self, cx: &mut Context<Self>) -> bool {
        let Some((ix, _)) = self.home.found.as_mut().and_then(|found| found.read.take()) else { return false };
        self.home.cursor = Some(ix.to_string());
        cx.notify();
        true
    }

    /// Return on what was found: its one primary button.
    pub(super) fn main_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &self.home.found else { return };
        match found.look.kind {
            Kind::Skill => self.add_one(cx),
            Kind::Skills if found.read.is_some() => self.add_one(cx),
            Kind::Skills => self.add_chosen(cx),
            Kind::Service | Kind::Command => self.add_service(window, cx),
            Kind::Failed => self.look_again(window, cx),
            _ => {}
        }
    }

    fn add_one(&mut self, cx: &mut Context<Self>) {
        let Some(offer) = self.home.found.as_ref().and_then(|found| found.one().filter(|offer| offer.can_add() && !found.was_added(offer))).cloned() else { return };
        self.add_offers(vec![offer], cx);
    }

    fn add_chosen(&mut self, cx: &mut Context<Self>) {
        let Some(found) = &self.home.found else { return };
        let mut chosen: Vec<usize> = found.chosen.iter().copied().collect();
        chosen.sort_unstable();
        let offers = chosen.into_iter().filter_map(|ix| found.look.skills.get(ix).cloned()).collect();
        self.add_offers(offers, cx);
    }

    fn add_offers(&mut self, offers: Vec<Offer>, cx: &mut Context<Self>) {
        let Some(found) = self.home.found.as_mut().filter(|found| !found.adding && !offers.is_empty()) else { return };
        found.adding = true;
        found.problem = None;
        let (client, text) = (self.client.clone(), found.text.clone());
        let task = cx.background_executor().spawn(async move { client.market_add(&offers) });
        cx.spawn(async move |this, cx| {
            let done = task.await;
            this.update(cx, |this, cx| {
                // (Added all the same where the field has moved on: Yours shows it.)
                this.read_now(cx);
                let Some(found) = this.home.found.as_mut().filter(|found| found.text == text) else { return };
                found.adding = false;
                match done {
                    Ok(done) => {
                        for offer in &mut found.look.skills {
                            if let Some(skill) = done.added.iter().find(|skill| skill.id == offer.name || Some(&skill.id) == offer.free.as_ref()) {
                                offer.installed = Some(skill.id.clone());
                                offer.clash = None;
                            }
                        }
                        // (What couldn't be added stays ticked, to try again.)
                        let failed: HashSet<&str> = done.failed.iter().map(|skill| skill.name.as_str()).collect();
                        let skills = &found.look.skills;
                        found.chosen.retain(|ix| skills.get(*ix).is_some_and(|offer| failed.contains(offer.name.as_str())));
                        found.problem = match done.failed.as_slice() {
                            [] => None,
                            [one] => Some(format!("{} wasn’t added. {}", one.title, one.message)),
                            [one, rest @ ..] => Some(format!("{} and {} more weren’t added. {}", one.title, rest.len(), one.message)),
                        };
                        found.added = Some(done);
                    }
                    Err(error) => found.problem = Some(kuvo_box::accounts::said(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// A service or a command: one Kuvo knows opens its page (connecting, where it isn't here
    /// yet); another is added right here.
    fn add_service(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(found) = &self.home.found else { return };
        match found.look.app.as_ref().map(|app| app.item.id.clone()) {
            Some(id) if self.has_app(&id) => self.open_app(&id, window, cx),
            Some(id) => self.connect_app(&id, window, cx),
            None if found.done.is_none() => self.add_integration(window, cx),
            None => {}
        }
    }

    /// Whether the service found is in the setup, as the list says now, else as looking did.
    fn has_app(&self, id: &str) -> bool {
        self.app_item(id).or_else(|| self.home.found.as_ref()?.look.app.as_ref().map(|app| &app.item)).is_some_and(|item| item.installed)
    }

    // ---- Drawn ----

    /// What was found, and the bar at the page's foot where there's a choice to confirm.
    pub(super) fn found_view(&mut self, cx: &mut Context<Self>) -> (AnyElement, Option<AnyElement>) {
        let Some(found) = &self.home.found else { return (div().into_any_element(), None) };
        let (look, done) = (found.look.clone(), found.done.clone());
        let mut out = Vec::new();
        if !look.trail.is_empty() && found.read.is_none() {
            out.push(self.trail(&look, cx));
        }
        let mut foot = None;
        match look.kind {
            Kind::Skills if found.read.is_none() => {
                out.push(self.list_view(&look, cx));
                foot = Some(self.list_foot(cx));
            }
            Kind::Skill | Kind::Skills => out.push(self.skill_view(cx)),
            Kind::Command => out.push(self.add_in_place(&look, done.as_deref(), cx)),
            Kind::Service if look.app.is_none() => out.push(self.add_in_place(&look, done.as_deref(), cx)),
            _ => out.push(self.other_view(&look, cx)),
        }
        (div().debug_selector(|| "market-found".into()).pt(space::S5).flex().flex_col().gap(space::S4).children(out).into_any_element(), foot)
    }

    /// How a page led to a repository: a step a line.
    fn trail(&self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let steps = look.trail.iter().map(|step| {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(space::S2)
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(step.line.clone()))
                .when(!step.code.is_empty(), |d| d.child(kuvo_ui::Chip::new(SharedString::from(format!("market-trail-{}", slug(&step.code))), step.code.clone())))
        });
        div().debug_selector(|| "market-trail".into()).flex().flex_col().gap(space::S1).children(steps).into_any_element()
    }

    pub(super) fn found_head(&self, tile: AnyElement, title: String, line: String, actions: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .flex()
            .items_start()
            .gap(space::S4)
            .child(tile)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(div().debug_selector(|| "market-found-title".into()).text_role(TextRole::PaneTitle).text_color(c.text).child(title))
                    .when(!line.is_empty(), |d| d.child(div().debug_selector(|| "market-found-line".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(line))),
            )
            .child(div().flex_none().h(px(32.)).flex().items_center().gap(space::S2).children(actions))
            .into_any_element()
    }

    pub(super) fn fact(&self, name: SharedString, value: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .py(space::S2)
                    .flex()
                    .items_baseline()
                    .gap(space::S4)
                    .text_ui(TypeSize::Small)
                    .child(div().w(px(FACT)).flex_none().text_color(c.text_muted).child(name))
                    .child(div().flex_1().min_w_0().text_color(c.text).child(value)),
            )
            .child(Divider::horizontal())
            .into_any_element()
    }

    /// A value with a quieter line under it.
    pub(super) fn told(&self, words: String, under: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        div().flex().flex_col().child(words).children(under.map(|under| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(under))).into_any_element()
    }

    /// One skill in full: whose it is, what it does, what's inside, and Add.
    fn skill_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = &self.home.found else { return div().into_any_element() };
        let Some(offer) = found.one().cloned() else { return div().into_any_element() };
        let (adding, problem, just) = (found.adding, found.problem.clone(), found.was_added(&offer));
        let failed = match &found.read {
            Some((_, Reading::Failed(why))) => Some(why.clone()),
            _ => None,
        };
        let reading = matches!(&found.read, Some((_, Reading::NotYet)));
        let listed = found.read.is_some().then(|| found.look.title.clone());
        let others = found.look.others.clone();
        let c = cx.theme().colors.clone();
        let tile = self.picture_tile(TILE_LARGE, offer.picture.as_deref(), false, Some("folder"), offer.by.as_deref(), cx);
        let mut actions = Vec::new();
        let draft = try_words(&offer.title, true);
        if just {
            actions.push(added("market-found-added".into(), "Added".into(), cx));
            actions.push(Button::new("market-found-try", "Try It").primary().on_click(cx.listener(move |_, _, _, cx| cx.emit(MarketEvent::Draft(draft.clone())))).into_any_element());
        } else if let Some(had) = offer.installed.clone() {
            actions.push(Button::new("market-found-open", "Open").on_click(cx.listener(move |this, _, window, cx| this.open_skill(&had, window, cx))).into_any_element());
        } else if offer.refused.is_none() {
            actions.push(Button::new("market-found-add", "Add Skill").primary().in_place().loading(adding).on_click(cx.listener(|this, _, _, cx| this.add_one(cx))).into_any_element());
        }
        let line = match (&offer.installed, &offer.by) {
            (Some(_), _) if !just => "You have this one.".to_owned(),
            (_, Some(by)) => format!("by {by}"),
            _ => String::new(),
        };
        let mut out = Vec::new();
        if let Some(listed) = listed {
            out.push(
                div()
                    .flex()
                    .child(Button::new("market-found-back", listed).ghost().hanging().icon(IconName::ChevronLeft).on_click(cx.listener(|this, _, _, cx| {
                        this.close_read(cx);
                    })))
                    .into_any_element(),
            );
        }
        out.push(self.found_head(tile, offer.title.clone(), line, actions, cx));
        if let Some(refused) = &offer.refused {
            out.push(notice("market-found-refused", Tone::Warning, refused.clone()).into_any_element());
        }
        if let Some(problem) = problem {
            out.push(notice("market-found-problem", Tone::Error, problem).into_any_element());
        }
        if just {
            out.push(
                Notice::inline("market-found-done", Tone::Success, "Every agent can use it from its next message, on all your computers.")
                    .action("Show in Yours", cx.listener(|this, _, _, cx| this.show_added(cx)))
                    .into_any_element(),
            );
        }
        if !offer.description.is_empty() {
            out.push(div().debug_selector(|| "market-found-words".into()).max_w(px(680.)).text_role(TextRole::Reading).text_color(c.text).child(offer.description.clone()).into_any_element());
        }
        let mut facts = vec![Divider::horizontal().into_any_element()];
        if !offer.from.is_empty() {
            facts.push(self.fact("From".into(), self.told(offer.from.clone(), None, cx), cx));
        }
        if let Some(inside) = &offer.inside {
            facts.push(self.fact("Inside".into(), self.told(inside.clone(), offer.inside_note.clone().or(offer.note.clone()), cx), cx));
        }
        if let Some(clash) = offer.clash.clone().filter(|_| !just) {
            facts.push(self.fact("Name".into(), div().text_color(c.warning_text).child(clash).into_any_element(), cx));
        }
        if let Some(others) = others {
            let more = others.text.clone();
            let see = Button::new("market-found-others", others.title).ghost().hanging().size(ButtonSize::Small).opens().on_click(cx.listener(move |this, _, window, cx| this.look_at(more.clone(), window, cx)));
            facts.push(self.fact("Also there".into(), div().flex().child(see).into_any_element(), cx));
        }
        out.push(div().flex().flex_col().children(facts).into_any_element());
        match (&offer.text, failed, reading) {
            (Some(text), _, _) => out.push(
                Card::new()
                    .selector("market-found-file")
                    .dense()
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child("SKILL.md"))
                    .child(Markdown::new("market-found-text", without_front(text)))
                    .into_any_element(),
            ),
            (None, Some(why), _) => out.push(kuvo_ui::CouldntLoad::new("market-found-unread", "Couldn’t read its SKILL.md").then(why).on_retry(cx.listener(|this, _, window, cx| {
                if let Some((ix, _)) = this.home.found.as_ref().and_then(|found| found.read.as_ref()) {
                    let id = ix.to_string();
                    this.read_offer(&id, window, cx);
                }
            })).like_rows(row_shape()).into_any_element()),
            (None, None, true) => out.push(LoadingRows::new("market-found-reading", "Reading its SKILL.md", row_shape()).count(2).into_any_element()),
            _ => {}
        }
        div().flex().flex_col().gap(space::S4).children(out).into_any_element()
    }

    /// Several skills: nothing ticked, what they are, and a bar at the foot that adds the ticked.
    fn list_view(&mut self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = &self.home.found else { return div().into_any_element() };
        let shown = found.shown(cx);
        let (chosen, filter) = (found.chosen.clone(), found.filter.clone());
        let owner = look.skills.first().and_then(|offer| offer.by.clone());
        let tile = self.picture_tile(TILE_LARGE, look.picture.as_deref(), false, Some("folder"), look.picture.as_ref().and(owner.as_deref()), cx);
        let head = self.found_head(tile, look.title.clone(), look.line.clone(), Vec::new(), cx);
        let free: Vec<usize> = shown.iter().copied().filter(|ix| look.skills[*ix].can_add()).collect();
        let all = !free.is_empty() && free.iter().all(|ix| chosen.contains(ix));
        let view = cx.entity().downgrade();
        let filtered = !filter.read(cx).text().trim().is_empty();
        let tools = div()
            .h(px(32.))
            .flex()
            .items_center()
            .justify_between()
            .gap(space::S4)
            .child(Checkbox::new("market-choose-all", all).label(if filtered { "Choose these" } else { "Choose all" }).disabled(free.is_empty()).on_change(move |on, _, cx| {
                view.update(cx, |this, cx| this.choose_all(on, cx)).ok();
            }))
            .when(look.skills.len() >= FILTERED_FROM, |d| d.child(kuvo_ui::SearchField::new("market-filter", &filter).filled().width(px(220.)).on_clear(|_, _, _| {})));
        let body = if shown.is_empty() {
            let words = filter.read(cx).text().trim().to_owned();
            kuvo_ui::Empty::new("market-filter-none", format!("None of the {} match “{words}”.", look.skills.len())).line().into_any_element()
        } else {
            let mixed = look.skills.iter().any(|offer| offer.by != look.skills[0].by);
            let rows = shown.iter().map(|ix| self.offer_row(*ix, &look.skills[*ix], chosen.contains(ix), mixed, cx)).collect();
            in_columns(rows, false)
        };
        div().flex().flex_col().gap(space::S4).child(head).child(div().flex().flex_col().gap(space::S1).child(tools).child(body)).into_any_element()
    }

    fn offer_row(&mut self, ix: usize, offer: &Offer, chosen: bool, mixed: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let id = ix.to_string();
        let (line, warns) = match (&offer.refused, &offer.clash) {
            (Some(refused), _) => (refused.clone(), true),
            (_, Some(clash)) => (clash.clone(), true),
            _ => (offer.line.clone(), false),
        };
        let view = cx.entity().downgrade();
        let ticked = id.clone();
        let tick = Checkbox::new(SharedString::from(format!("market-choose-{id}")), chosen).disabled(!offer.can_add()).on_change(move |_, _, cx| {
            view.update(cx, |this, cx| this.choose(&ticked, cx)).ok();
        });
        let cursor = self.home.cursor.as_deref() == Some(id.as_str());
        let (pressed, read) = (id.clone(), id.clone());
        let can = offer.can_add();
        let mut row = ListRow::new(SharedString::from(format!("market-offer-{id}")), offer.title.clone())
            .inset()
            .spacing(RowSpacing::Dense)
            .selected(cursor)
            .muted(offer.refused.is_some())
            .start_slot(div().on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()).child(tick))
            .description_element(div().truncate().text_role(TextRole::RowDetail).text_color(if warns { c.warning_text } else { c.text_muted }).child(line))
            // (The row ticks: that's what the list is for. Reading one first is its button.)
            .on_click(cx.listener(move |this, _, window, cx| if can { this.choose(&pressed, cx) } else { this.read_offer(&pressed, window, cx) }));
        if let Some(by) = offer.by.clone().filter(|_| mixed) {
            row = row.title_extra(div().max_w(px(180.)).truncate().text_ui(TypeSize::Caption).text_color(c.text_faint).child(by));
        }
        if offer.installed.is_some() {
            row = row.end_slot(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("You have it"));
        }
        row = row.end_slot(Button::new(SharedString::from(format!("market-read-{id}")), "Read").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            cx.stop_propagation();
            this.read_offer(&read, window, cx);
        })));
        ruled(row, cursor.then(|| self.keeps_in_view(cx)))
    }

    /// How many are chosen and Add; once added, that and where they went.
    fn list_foot(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(found) = &self.home.found else { return div().into_any_element() };
        let c = cx.theme().colors.clone();
        let count = found.chosen.len();
        let done = found.added.as_ref().map(|added| added.added.len()).filter(|added| *added > 0);
        let words = match (&found.problem, done, count) {
            (Some(problem), ..) => problem.clone(),
            (_, Some(1), 0) => "1 added. Every agent can use it from its next message.".to_owned(),
            (_, Some(added), 0) => format!("{added} added. Every agent can use them from its next message."),
            (_, _, 0) => "Nothing chosen yet".to_owned(),
            _ => String::new(),
        };
        let failed = found.problem.is_some();
        let label = match count {
            0 => "Add Skills".to_owned(),
            1 => "Add 1 Skill".to_owned(),
            _ => format!("Add {count} Skills"),
        };
        let button = if done.is_some() && count == 0 {
            Button::new("market-show-yours", "Show in Yours").primary().on_click(cx.listener(|this, _, _, cx| this.show_added(cx)))
        } else {
            Button::new("market-add-chosen", label).primary().in_place().loading(found.adding).disabled(count == 0).on_click(cx.listener(|this, _, _, cx| this.add_chosen(cx)))
        };
        div()
            .debug_selector(|| "market-foot".into())
            .w_full()
            .min_h(px(56.))
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().debug_selector(|| "market-foot-words".into()).flex_1().min_w_0().text_ui(TypeSize::Small).text_color(if failed { c.danger } else { c.text_muted }).child(words))
            .child(button)
            .into_any_element()
    }

    /// Yours, with what was just added marked in it.
    fn show_added(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<String> = self.home.found.as_ref().and_then(|found| found.added.as_ref()).map(|added| added.added.iter().map(|skill| skill.id.clone()).collect()).unwrap_or_default();
        self.show_half(Half::Yours, cx);
        self.home.cursor = ids.first().cloned();
        self.home.mark(ids);
    }

    /// Looking, a service Kuvo knows, nothing there, or it couldn't look.
    fn other_view(&mut self, look: &Look, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let mut out = Vec::new();
        let mut actions = Vec::new();
        let line = look.line.clone();
        let mut title = look.title.clone();
        let tile = match (&look.app, look.kind) {
            (Some(app), _) => {
                title.clone_from(&app.item.title);
                self.picture_tile(TILE_LARGE, app.item.logo.as_deref(), true, Some("globe"), None, cx)
            }
            (_, Kind::Looking | Kind::Wait) => self.picture_tile(TILE_LARGE, None, false, Some(look.icon.as_deref().unwrap_or("globe")), look.owner.as_deref(), cx),
            _ => self.picture_tile(TILE_LARGE, None, false, Some("globe"), None, cx),
        };
        match look.kind {
            Kind::Service => {
                let label = if look.app.as_ref().is_some_and(|app| self.has_app(&app.item.id)) { "Open" } else { "Connect" };
                actions.push(Button::new("market-found-service", label).when(label == "Connect", Button::primary).on_click(cx.listener(|this, _, window, cx| this.add_service(window, cx))).into_any_element());
                if let Some(app) = look.app.as_ref().filter(|app| !app.item.summary.is_empty()) {
                    out.push(div().text_role(TextRole::Reading).text_color(c.text).child(app.item.summary.clone()).into_any_element());
                }
            }
            Kind::Nothing => {
                if let Some(url) = look.url.clone() {
                    actions.push(Button::new("market-found-page", "Open Page").away().on_click(move |_, _, cx| kuvo_ui::links::open(&url, kuvo_ui::links::Place::Marketplace, cx)).into_any_element());
                }
            }
            Kind::Wait => {
                let words = match look.until {
                    Some(until) => format!("GitHub asked Kuvo to wait. Kuvo looks again at {}.", crate::time::clock_after(until)),
                    None => "GitHub asked Kuvo to wait. Kuvo looks again soon.".to_owned(),
                };
                out.push(Notice::inline("market-found-wait", Tone::Info, words).callout().icon(IconName::Clock).detail("You can leave this page. Kuvo tells you when it’s ready, and you decide then.").into_any_element());
                actions.push(Button::new("market-found-stop", "Stop Looking").on_click(cx.listener(|this, _, _, cx| this.stop_looking(None, cx))).into_any_element());
            }
            Kind::Failed => actions.push(Button::new("market-found-retry", "Try Again").on_click(cx.listener(|this, _, window, cx| this.look_again(window, cx))).into_any_element()),
            _ => {}
        }
        if let Some(hint) = &look.hint {
            out.push(div().debug_selector(|| "market-found-hint".into()).max_w(px(680.)).text_role(TextRole::Reading).text_color(c.text_muted).child(hint.clone()).into_any_element());
        }
        let head = self.found_head(tile, title, line, actions, cx);
        div().flex().flex_col().gap(space::S4).child(head).children(out).into_any_element()
    }
}

/// A SKILL.md's instructions: what's before them (its name and description) is said over them.
pub(super) fn without_front(text: &str) -> &str {
    let Some(rest) = text.trim_start_matches('\u{feff}').strip_prefix("---") else { return text };
    rest.split_once("\n---").map_or(text, |(_, body)| body.trim_start_matches('-').trim_start())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_shows_its_instructions_without_what_is_said_over_them() {
        assert_eq!(without_front("---\nname: notes\ndescription: Take notes.\n---\n\n# Notes\n"), "# Notes\n");
        assert_eq!(without_front("# Notes"), "# Notes");
        assert_eq!(without_front("---\nnever closed"), "---\nnever closed");
    }
}
