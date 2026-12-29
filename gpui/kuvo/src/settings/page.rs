//! Drawing Settings: a side's sidebar (whose it is, its search, its sections, the row to the other
//! side) and a page (its title, quiet group
//! labels, a card of rows for each group, each row's name and line on the left and its control on
//! the right), with what the box refused over it, a confirm, or the sign-in sheet.

use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{
    AnyElement, App, AppContext as _, Context, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, list,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::Level;
use kuvo_ui::{
    ActiveTheme, CouldntLoad, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu},
    group::{Empty, ListHeader},
    row::{ListRow, NavRow, RowSpacing, SectionHeader},
    small::{Switch, spinner},
    theme::{APCA_FAINT, APCA_MARK, ensure_minimum_contrast, radius, space},
};

use super::rows::{AccountLayout, Act, TitleAction, Chip, Control, FlowDrawn, Layout, Leading, Meter, Part, Push, Row, Step, Style, Tone};
use kuvo_box::settings_pages::{BadgeTone, FlowState};
use super::{Item, PAGE_WIDTH, Pick, SettingsView, Side, box_key, yours_key};
use crate::time;

/// The most room the computers an account is on take in its row's margin.
const PLACES_WIDTH: gpui::Pixels = px(200.);
/// The most room how a computer stands takes beside its name, so the name is never pushed out.
const STANDING: gpui::Pixels = px(152.);
/// From how many letters those, and what's beside its name, may be cut: the whole is under the pointer.
const LONG_PLACES: usize = 24;
const LONG_CHIP: usize = 20;

impl SettingsView {
    /// The sidebar: the search, this app's topics, then your computers by name, each with how
    /// it's reached; under them, Add a Machine…. While searching, the page shows what's found
    /// (`search.rs`) and none of them is picked; picking one leaves the search.
    pub fn sidebar(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let searching = self.is_searching();
        let open = (self.side() == Side::Yours && !searching).then(|| self.section().to_owned());
        let mut rows: Vec<AnyElement> = Vec::new();
        let nav = |selector: String, row: NavRow, open: bool| -> AnyElement {
            // The open one under the theme's own selected wash (not a raised card, #723).
            div().debug_selector(move || selector).pb(space::S0_5).child(row.selected(open)).into_any_element()
        };
        let behind = open.as_deref().and_then(super::layout::behind).map(str::to_owned);
        let open = behind.or(open);
        for entry in self.entries(Side::Yours) {
            if super::layout::behind(&entry.id).is_some() {
                continue;
            }
            let selector = format!("setting-{}", entry.id);
            let place = yours_key(&entry.id);
            let open = open.as_deref() == Some(entry.id.as_str());
            // (Said only while something there needs you: an account signed out somewhere.)
            let needs = self.needs(&entry.id).map(|words| {
                let bg = open.then(|| c.sidebar.blend(c.selected));
                let (words_selector, dot_selector) = (format!("{selector}-standing"), format!("{selector}-dot"));
                let faint = bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
                let dot = bg.map_or(c.warning, |bg| ensure_minimum_contrast(c.warning, bg, APCA_MARK));
                div().flex().items_center().gap(space::S2)
                    .child(div().debug_selector(move || words_selector).text_role(TextRole::Meta).text_color(faint).child(words.to_owned()))
                    .child(div().debug_selector(move || dot_selector).size(px(7.)).rounded(radius::PILL).bg(dot))
            });
            let row = NavRow::new(SharedString::from(selector.clone()), entry.title.clone()).icon(entry.icon).when_some(needs, |row, needs| row.trailing(needs)).on_click(cx.listener(move |this, _, _, cx| {
                this.leave_search(cx);
                cx.emit(Pick { place: place.clone(), record: true });
            }));
            rows.push(nav(selector, row, open));
        }
        // Your computers, each once.
        let shown = (self.side() == Side::Computer).then(|| self.computer_key().map(str::to_owned));
        let computers = self.listed_computers();
        if !computers.is_empty() {
            rows.push(div().pt(space::S2).child(SectionHeader::new("settings-computers", "Computers")).into_any_element());
        }
        let here = self.this_box().to_owned();
        // (Only what the box last said, while it doesn't answer: names, and nothing of how they stand.)
        let unchecked = self.unchecked(cx);
        let page = self.computers_page.as_ref().map(|page| page.read(cx));
        let switching_here = page.is_some_and(|page| page.switching_here());
        // (A sandbox still being made is listed as it's made: its page says how it stands.)
        for computer in computers {
            let key = (!computer.here).then(|| computer.key.clone());
            let is_shown = shown.as_ref() == Some(&key);
            let open = is_shown && !searching;
            let row_bg = open.then(|| c.sidebar.blend(c.selected));
            let reached = unchecked.is_some() || computer.here || computer.reach == "connected" && !computer.is_older();
            let name = if computer.here { here.clone() } else { computer.name.clone() };
            let selector = format!("settings-computer-{}", if computer.here { "here" } else { computer.key.as_str() });
            let place = box_key(key.as_deref().unwrap_or_default(), "");
            // (A computer that's fine says nothing here; one that isn't says how it stands, as its
            // box words it, with its mark.)
            let standing = match &unchecked {
                _ if page.is_some_and(|page| page.switching(&computer.key)) => Some(("Switching…".into(), crate::computers::Mark::Busy)),
                Some(_) if switching_here => crate::computers::standing_mark(&computer),
                Some(unchecked) => unchecked.stands.words(false).filter(|_| computer.here).map(|words| {
                    let mark = if unchecked.stands.at_work() { crate::computers::Mark::Busy } else { crate::computers::Mark::Dot(crate::computers::DotTone::Warning) };
                    (words.row.to_owned(), mark)
                }),
                None => crate::computers::standing_mark(&computer).filter(|_| self.computers_unread().is_none()),
            };
            let faint = row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
            let trailing = standing.map(|(words, mark)| {
                let words_selector = format!("{selector}-standing");
                let dot_selector = format!("{selector}-dot");
                let mark: AnyElement = match mark {
                    crate::computers::Mark::Busy => kuvo_ui::small::spinner(SharedString::from(format!("{selector}-spin")), kuvo_ui::IconSize::XSmall, c.text_muted).into_any_element(),
                    crate::computers::Mark::Dot(tone) => {
                        let color = match tone {
                            crate::computers::DotTone::Away => c.text_faint,
                            crate::computers::DotTone::Accent => c.accent,
                            crate::computers::DotTone::Warning => c.warning,
                        };
                        let color = row_bg.map_or(color, |bg| ensure_minimum_contrast(color, bg, APCA_MARK));
                        div().debug_selector(move || dot_selector).size(px(7.)).rounded(radius::PILL).bg(color).into_any_element()
                    }
                };
                div().flex().items_center().gap(space::S2).child(div().debug_selector(move || words_selector).max_w(STANDING).truncate().text_role(TextRole::Meta).text_color(faint).child(words)).child(mark)
            });
            let row = NavRow::new(SharedString::from(selector.clone()), name).icon(crate::computers::system_icon(&computer)).muted(!reached);
            let row = match trailing {
                Some(trailing) => row.trailing(trailing),
                None => row,
            };
            let row = row
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.leave_search(cx);
                    cx.emit(Pick { place: place.clone(), record: true });
                }));
            rows.push(nav(selector, row, open));
        }
        // Machines still joining: quiet, the box's short words beside them; their page is this
        // computer's, where they're said whole.
        let joining = self.computers_page.as_ref().map(|page| page.read(cx).joining().to_vec()).unwrap_or_default();
        for machine in joining {
            let selector = format!("settings-joining-{}", machine.name);
            let words_selector = format!("{selector}-standing");
            let faint = c.text_faint;
            let row = NavRow::new(SharedString::from(selector.clone()), machine.name.clone())
                .icon(crate::computers::system_icon(&machine))
                .muted(true)
                .when(unchecked.is_none(), |row| row.trailing(div().debug_selector(move || words_selector).text_role(TextRole::Meta).text_color(faint).child(machine.title.clone())))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(Pick { place: box_key("", super::OVERVIEW), record: true })));
            rows.push(nav(selector, row, false));
        }
        if let Some(unchecked) = &unchecked && !switching_here {
            let line = unchecked.line(self.now.unwrap_or_else(crate::time::now_ms));
            rows.push(div().px(space::S2).py(space::S1_5).child(CouldntLoad::new("settings-computers-unchecked", line).note()).into_any_element());
        }
        // The others, while they aren't read: said, never drawn as none.
        match self.computers_unread() {
            Some(Ok(())) => rows.push(div().px(space::S2).py(space::S1_5).child(kuvo_ui::small::LoadingLabel::new("settings-computers-loading", "Loading your computers…")).into_any_element()),
            Some(Err(why)) => rows.push(div().px(space::S2).py(space::S1_5).child(kuvo_ui::CouldntLoad::new("settings-computers-failed", "Your other computers couldn’t be read.").then(why).dense()
                .on_retry(cx.listener(|this, _, _, cx| {
                    if let Some(page) = &this.computers_page {
                        page.update(cx, |_, cx| cx.emit(crate::computers::ComputersEvent::ReadAgain));
                    }
                }))).into_any_element()),
            None => {}
        }
        let adding = open.as_deref() == Some("add");
        let add = NavRow::new("settings-add-machine", "Add a Computer…").icon(IconName::Plus).muted(!adding).selected(adding).on_click(cx.listener(|this, _, _, cx| {
            this.leave_search(cx);
            cx.emit(Pick { place: yours_key("add"), record: true });
        }));
        rows.push(div().debug_selector(|| "settings-add-machine".into()).pb(space::S0_5).child(add).into_any_element());
        // Said at the sidebar's foot, below what scrolls, only where the page beside it doesn't say it.
        let problem = self.sections_problem().filter(|_| unchecked.is_none() && !self.page_says_unread()).map(|why| {
            let name = self.computer_name();
            div().flex_none().px(space::S2).pb(space::S3).child(CouldntLoad::new("settings-sections-problem", format!("{name}’s settings couldn’t be read."))
                .then(why.to_owned()).dense()
                .on_retry(cx.listener(|this, _, _, cx| this.read_sections(cx))).retrying(self.reading_sections))
        });
        div()
            .id("settings-sidebar")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px(space::S4).pt(space::S2).pb(space::S3).child(kuvo_ui::SearchField::new("settings-search", &self.search).filled()),
            )
            .child(div().id("settings-sections").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.sections_scroll).px(space::S2).pb(space::S4).children(rows))
            .children(problem)
            .into_any_element()
    }

    /// The timestamp or manual refresh status shown beside the refresh button.
    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let body: AnyElement = match item {
            Item::Title(title, action) => {
                let action = action.map(|action| {
                    let TitleAction { key, step, busy } = *action;
                    let control = busy.map_or_else(|| Control::Steps(vec![step]), Control::Busy);
                    div().flex_none().child(self.control(&key, control, cx))
                });
                // (A page behind another's row: the way back over its title.)
                let back = super::layout::behind(self.section()).filter(|_| self.side() == Side::Yours && !self.is_searching());
                let back = back.and_then(|topic| super::rows::YOURS.iter().find(|listed| listed.id == topic)).map(|listed| {
                    let place = yours_key(listed.id);
                    div().pt(space::S6).pb(space::S2).flex().child(
                        Button::new("settings-back", listed.title).ghost().icon(IconName::ChevronLeft).size(ButtonSize::Small).hanging().on_click(cx.listener(move |_, _, _, cx| cx.emit(Pick { place: place.clone(), record: true }))),
                    )
                });
                let head = div().when(back.is_none(), |d| d.pt(space::S8)).flex().items_center().justify_between().gap(space::S4)
                    .child(div().debug_selector(|| "settings-title".into()).min_w_0().text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                    .children(action);
                div().children(back).child(head).into_any_element()
            }
            // Every group's heading (a group never draws without one: `mod.rs`).
            Item::Group { label, words, mark } => {
                // (What's typed in the field under it and isn't saved yet.)
                let typed = match self.items.get(ix + 1) {
                    Some(Item::Row { row, .. }) if self.can_save(row, cx) => Some((row.key.clone(), matches!(row.control, Control::Field { busy: Some(_), .. }))),
                    _ => None,
                };
                let save = typed.map(|(key, busy)| {
                    Button::new(SharedString::from(format!("{key}-save")), "Save").size(ButtonSize::Row).outlined().disabled(busy).on_click(cx.listener(move |this, _, _, cx| this.save_field(&key, false, cx)))
                });
                let head = ListHeader::new(("settings-group", ix), label).selector(format!("settings-group-{ix}")).meta(words)
                    .mark(mark.and_then(|mark| kuvo_ui::icon::Mark::of_service(&mark)));
                match save {
                    Some(save) => head.end_slot(save),
                    None => head,
                }.into_any_element()
            }
            Item::Row { row, first, last } => {
                // (With no heading over it, the room one would have.)
                let apart = first && row.apart;
                let beside_marks = matches!(row.leading, Leading::Plain(_) | Leading::Going | Leading::Done | Leading::Failed) && self.beside_marks(ix);
                let element = self.row(*row, first, last, beside_marks, cx);
                if apart { div().pt(space::S6).child(element).into_any_element() } else { element }
            }
            Item::PickHead { back, title, line } => self.pick_head(back, title, line, cx),
            Item::Pick { item, on, first, last } => self.pick_row(item, on, first, last, cx),
            Item::Note { key, words, busy: true, .. } => {
                let first = self.items.iter().find_map(|item| match item { Item::Note { key, busy: true, .. } => Some(key), _ => None });
                if first == Some(&key) {
                    kuvo_ui::small::LoadingLabel::new(gpui::SharedString::from(key), words).into_any_element()
                } else {
                    div().into_any_element()
                }
            },
            Item::Note { key, words, busy: false, warning: true } => div()
                .pt(space::S4)
                .child(kuvo_ui::Notice::said(key.clone(), kuvo_ui::Tone::Warning, words)
                    .action("Try Again", cx.listener(move |this, _, _, cx| {
                        if key == "note-yours-problem" {
                            if let Some(store) = cx.try_global::<crate::yours::Store>() { store.retry_save(); }
                            this.rebuild(cx);
                        } else if key == "project-review-note" || key.starts_with("projects-") {
                            this.retry_project_read(&key, cx);
                        } else {
                            this.retry_read(cx);
                        }
                    })))
                .into_any_element(),
            Item::Note { key, words, .. } => Empty::new(SharedString::from(key), words).line().into_any_element(),
            Item::Asked { key, words } => div().pt(space::S4).child(kuvo_ui::small::LoadingLabel::new(SharedString::from(key), words).flush()).into_any_element(),
            Item::Nothing(query) => div().pt(space::S4).child(Empty::new("settings-nothing-found", format!("No settings match “{query}”.")).then("Try fewer words, or other ones.")).into_any_element(),
            Item::Aside { key, icon, title, words } => div()
                .h(px(560.))
                .flex()
                .items_center()
                .child(Empty::new(key, title).icon(icon).then(words).whole())
                .into_any_element(),
            Item::Unreached(line) => crate::stale::unreached("settings-unreached", &line, self.fresh_retrying(), cx.listener(|this, _, _, cx| this.try_again(cx)), cx),
            Item::Unanswered { title, words } => div()
                .h(px(560.))
                .flex()
                .items_center()
                .child(CouldntLoad::new("settings-tab-unanswered", title).selector("settings-tab-unanswered").icon(IconName::Computer).then(words).on_retry(cx.listener(|this, _, _, cx| this.try_again_tab(cx))).whole())
                .into_any_element(),
            Item::End => div().h(space::S10).into_any_element(),
            Item::ProjectReview(card) => card.upgrade().and_then(|card| crate::ask_card::over(&card, cx)).unwrap_or_else(|| div().into_any_element()),
            Item::ComputerPage => self.computers_page.clone().map_or_else(|| div().into_any_element(), |page| page.update(cx, |page, cx| page.page(cx))),
            Item::Plans => div().pt(space::S6).children(self.plans().cloned()).into_any_element(),
            Item::Asking => div().pt(space::S6).child(kuvo_ui::LoadingRows::new("computer-asking", format!("Asking {}", self.computer_name()), kuvo_ui::RowShape::new(px(0.)).one_line().in_card().end(px(28.))).count(3)).into_any_element(),
        };
        div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body)).into_any_element()
    }

    /// Whether a row of the card `ix` is in has an agent's mark: the icons beside it take its room.
    fn beside_marks(&self, ix: usize) -> bool {
        let row = |ix: &usize| match self.items.get(*ix) { Some(Item::Row { row, first, last }) => Some((&row.leading, *first, *last)), _ => None };
        let start = (0..=ix).rev().find(|ix| row(ix).is_none_or(|(_, first, _)| first)).unwrap_or(ix);
        (start..).map_while(|ix| row(&ix)).scan(false, |ended, (leading, _, last)| (!std::mem::replace(ended, last)).then_some(leading)).any(|leading| matches!(leading, Leading::Mark(_)))
    }

    fn row(&mut self, row: Row, first: bool, last: bool, beside_marks: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        match row.layout {
            Layout::Bare => return self.bare_row(row, cx),
            Layout::Heading => return self.heading(row, cx),
            Layout::Above => return self.above(row, cx),
            Layout::Alone => return self.alone(row, cx),
            Layout::Add => return self.add_row(row, first, last, cx),
            Layout::Beside => {}
        }
        if matches!(&row.control,Control::Busy(words) if words=="Reading…") {
            return kuvo_ui::small::LoadingLabel::new(SharedString::from(format!("{}-reading",row.key)),format!("Reading {}…",row.title)).compact().into_any_element();
        }
        if let Control::Parts(parts) = &row.control {
            return parts_card(&row, parts, first, last, cx);
        }
        if matches!(row.control, Control::Options(_)) {
            return self.options(row, first, last, cx);
        }
        let Row { key, leading, title, detail, said, tone, why, control, badge, notice, notice_act, problem, flow, aside, measuring, tags, standing, mut account_layout, mono, .. } = row;
        // A failed read can arrive as a warning from any computer, including
        // earlier releases. Keep its words and retry the view, never a write.
        let retry = tone == Tone::Warning && (matches!(control, Control::None | Control::Text(_)));
        if matches!(account_layout, Some(AccountLayout::Banner)) {
            let banner = kuvo_ui::Notice::said(key.clone(), kuvo_ui::Tone::Warning, title);
            let banner = if retry {
                banner.action("Try Again", cx.listener(|this, _, _, cx| this.retry_read(cx)))
            } else {
                banner.trailing(self.control(&key, control, cx))
            };
            return div().pt(space::S4).child(banner).into_any_element();
        }
        // An account on all your computers: what's wrong with it where, and that it's ready.
        let everywhere = matches!(account_layout, Some(AccountLayout::Everywhere { .. }));
        let (chip, ready, troubles, all_places) = match &mut account_layout {
            Some(AccountLayout::Everywhere { chip, ready, troubles, all_places }) => (chip.take(), *ready, std::mem::take(troubles), all_places.take()),
            _ => (None, false, Vec::new(), None),
        };
        let long_chip = chip.as_ref().is_some_and(|chip| chip.chars().count() > LONG_CHIP);
        let chip = chip.map(|chip| kuvo_ui::Chip::new(SharedString::from(format!("{key}-chip")), chip.clone()).small().pill().quiet().map(|drawn| if long_chip { drawn.shrinks().tooltip(chip) } else { drawn }));
        let troubles: Vec<AnyElement> = troubles.into_iter().enumerate().map(|(ix, trouble)| {
            let id = format!("{key}-trouble-{ix}");
            let signing_in = self.signing_in(trouble.push.as_ref().and_then(|push| push.act.as_ref()));
            let end = match (trouble.push, trouble.why) {
                _ if signing_in.is_some() => signing_in,
                (Some(Push { label, act: Some(act), .. }), _) => Some(Button::new(SharedString::from(format!("{id}-button")), label).size(ButtonSize::Row).primary()
                    .on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element()),
                (_, Some(why)) => Some(div().pt(px(3.)).text_ui(TypeSize::Small).text_color(c.text_muted).child(why).into_any_element()),
                _ => None,
            };
            let notice = kuvo_ui::Notice::inline(id, kuvo_ui::Tone::Warning, trouble.words).detail(trouble.detail);
            match end {
                Some(end) => notice.trailing(end).into_any_element(),
                None => notice.into_any_element(),
            }
        }).collect();
        // A list with nothing in it (or nothing that matches): the empty state, as its card's row.
        if !retry && title.is_empty() && matches!(control, Control::None) && matches!(leading, Leading::None) && !detail.is_empty() && notice.is_none() && flow.is_none() {
            return Empty::new(SharedString::from(key.clone()), detail).selector(key).in_card(first, last).into_any_element();
        }
        // A folded line: its chevron at its end, pressed whole to open or fold it.
        let (leading, control, folds) = match control {
            Control::Fold { open, act } => (Leading::None, Control::None, Some((open, act))),
            control => (leading, control, None),
        };
        let tile = px(28.);
        // (An item of a kind, as the Vault lists them: its line stays one line, cut in its middle,
        // the whole of it in a tooltip.)
        let one_line = matches!(leading, Leading::Icon(_));
        // (A title that says something in words wraps in a narrow window; an item's name is cut.)
        let says = !everywhere && matches!(leading, Leading::None | Leading::Plain(_) | Leading::Going | Leading::Done | Leading::Failed);
        let line_id = SharedString::from(format!("{key}-line"));
        let (mark, letter) = (format!("{key}-mark"), format!("{key}-initial"));
        let indent = if matches!(leading, Leading::None) { px(0.) } else { tile };
        let leading: Option<AnyElement> = match leading {
            Leading::None => None,
            Leading::Mark(service) => Some(match kuvo_ui::icon::Mark::of_service(&service) {
                Some(drawn) => kuvo_ui::AvatarFrame::new(tile).selector(mark).child(drawn.size(space::S5)).into_any_element(),
                // A service a newer box names, with no mark here: its first letter.
                None => div().debug_selector(move || letter).child(initial(&service)).into_any_element(),
            }),
            Leading::Provider(id) => Some(kuvo_ui::AvatarFrame::new(tile).selector(mark).child(kuvo_ui::icon::Mark::opencode_provider(&id).size(space::S5)).into_any_element()),
            Leading::Initial(name) => Some(div().debug_selector(move || letter).child(initial(&name)).into_any_element()),
            // An integration's picture, on its plate as Marketplace draws it; its first letter
            // until it's read, or where there's none.
            Leading::Logo { route, name } => Some(match self.logo(&route, cx) {
                Some(image) => {
                    let id = format!("{key}-logo");
                    div().debug_selector(move || id).flex().flex_none().items_center().justify_center().size(tile).rounded(radius::NAV).bg(c.art.logo_plate).border_1().border_color(c.border).overflow_hidden()
                        .child(gpui::StyledImage::object_fit(gpui::img(image).size(px(18.)), gpui::ObjectFit::Contain)).into_any_element()
                }
                None => div().debug_selector(move || letter).child(initial(&name)).into_any_element(),
            }),
            // What kind of thing it is, in a tile of its own.
            Leading::Icon(icon) => {
                let id = format!("{key}-icon");
                Some(div().debug_selector(move || id).flex().flex_none().items_center().justify_center().size(tile).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(icon).size(IconSize::Nav).color(c.icon)).into_any_element())
            }
            // How it stands, or what it is, by an icon alone: each in the same room.
            Leading::Plain(_) | Leading::Going | Leading::Done | Leading::Failed => {
                let (id, drawn) = match leading {
                    Leading::Plain(icon) => (format!("{key}-icon"), Icon::new(icon).size(IconSize::Nav).color(c.icon).into_any_element()),
                    Leading::Done => (format!("{key}-done"), Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
                    Leading::Failed => (format!("{key}-failed"), Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element()),
                    _ => (format!("{key}-going"), spinner(SharedString::from(format!("{key}-spinner")), IconSize::Nav, c.text_muted).into_any_element()),
                };
                Some(div().debug_selector(move || id).flex().flex_none().items_center().map(|d| if beside_marks { d.justify_center().size(tile) } else { d.size(space::S5) }).child(drawn).into_any_element())
            }
            Leading::Face { bot, look } => {
                let id = format!("{key}-face");
                Some(kuvo_ui::AvatarFrame::new(tile).selector(id).child(crate::bot_face::bot_face(&bot, &look, kuvo_ui::AvatarSize::Medium.pixels())).into_any_element())
            }
        };
        // A list's search, across its card's row.
        if matches!(&control, Control::Field { save: Act::Filter, .. }) {
            let control = self.control(&key, control, cx);
            return ListRow::new(SharedString::from(key.clone()), "").selector(key).body(control).spacing(RowSpacing::Dense).in_card(first, last).into_any_element();
        }
        let badge = badge.map(|(words, tone)| badge_of(&key, words, tone, cx));
        // What's wrong with it, inside its row as the one notice (its first line what happened,
        // the rest why).
        let notice = notice.map(|(words, tone)| {
            let tone = if tone == Tone::Warning { kuvo_ui::Tone::Warning } else { kuvo_ui::Tone::Info };
            let (what, why) = words.split_once('\n').map_or((words.clone(), None), |(what, why)| (what.to_owned(), Some(why.to_owned())));
            let notice = kuvo_ui::Notice::inline(format!("{key}-notice"), tone, what).detail_opt(why);
            let buttons = self.buttons(&key, notice_act.into_iter().collect(), cx);
            if buttons.is_empty() {
                return notice.into_any_element();
            }
            // (In a narrow window its button goes under its words, which keep their room.)
            div().w_full().min_w_0().flex().flex_wrap().items_center().gap_x(space::S2)
                .child(div().flex_1().min_w(px(200.)).max_w_full().child(notice)).children(buttons).into_any_element()
        });
        let problem = problem.map(|words| kuvo_ui::Notice::inline(format!("{key}-problem"), kuvo_ui::Tone::Error, words));
        let flow = flow.map(|flow| self.flow(&key, flow, cx));
        // A row that opens a page is pressed whole, its › at the end; a folded line, its ⌄ or ⌃ there.
        let presses = match (&control, &folds) {
            (Control::Opens(act), _) => Some((act.clone(), true)),
            (_, Some((_, act))) => Some((act.clone(), false)),
            _ => None,
        };
        let control = match control {
            Control::Opens(_) | Control::None => None,
            control => Some(self.control(&key, control, cx)),
        };
        let aside = aside.map(|words| {
            let selector = format!("{key}-aside");
            if everywhere {
                // (Computers' names can be long: cut here, whole under the pointer.)
                let whole = SharedString::from(all_places.unwrap_or_else(|| words.clone()));
                return div().id(SharedString::from(selector.clone())).debug_selector(move || selector).max_w(PLACES_WIDTH).truncate().text_ui(TypeSize::Small).text_color(c.text_muted)
                    .when(whole != words || words.chars().count() > LONG_PLACES, |d| d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(whole.clone()).build(cx)))
                    .child(words).into_any_element();
            }
            div().debug_selector(move || selector).flex_none().text_ui(if folds.is_some() { TypeSize::Small } else { TypeSize::Body }).text_color(c.text_muted).child(words).into_any_element()
        }).or_else(|| measuring.then(|| kuvo_ui::LoadingWords::new(format!("{key}-measuring"), "Measuring").into_any_element()));
        // What isn't as usual, quietly, each apart.
        let tags = (!tags.is_empty()).then(|| {
            let selector = format!("{key}-tags");
            div().debug_selector(move || selector).flex_none().flex().items_center().gap(space::S4).text_ui(TypeSize::Small).text_color(c.text_muted).children(tags)
        });
        let control = if retry && detail.is_empty() {
            let button = Button::new(SharedString::from(format!("{key}-try-again")), "Try Again")
                .size(ButtonSize::Row).on_click(cx.listener(|this, _, _, cx| this.retry_read(cx)));
            Some(div().flex().items_center().gap(space::S2).children(control).child(button).into_any_element())
        } else { control };
        let needs_you = format!("{key}-needs-you");
        // A row that needs you (a sign-in that ended): the box's line as the one notice inside it;
        // else its quiet line.
        let line: Option<AnyElement> = (!detail.is_empty()).then(|| {
            if tone == Tone::Warning {
                kuvo_ui::Notice::inline(needs_you, kuvo_ui::Tone::Warning, detail)
                    .when(retry, |notice| notice.action("Try Again", cx.listener(|this, _, _, cx| this.retry_read(cx))))
                    .into_any_element()
            } else if one_line {
                let words = SharedString::from(detail.clone());
                div().id(line_id.clone()).min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis_middle().text_ui(TypeSize::Small).text_color(c.text_muted)
                    .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx)).child(detail).into_any_element()
            } else {
                div().text_ui(TypeSize::Small).text_color(c.text_muted).child(detail).into_any_element()
            }
        });
        // Who changed it, or what it waits for: under its line, what takes it back at the end.
        let line = match said {
            Some(said) => Some(div().flex().flex_col().children(line).child(said_line(&key, said, cx)).into_any_element()),
            None => line,
        };
        let why = why.map(|why| Empty::new(SharedString::from(format!("{key}-why")), why).icon(IconName::Info).reason());
        let (ready_selector, standing_selector) = (format!("{key}-ready"), format!("{key}-standing"));
        let mut drawn = ListRow::new(SharedString::from(key.clone()), title.clone()).selector(key).in_card(first, last);
        if says {
            drawn = drawn.wrap_title();
        }
        if mono {
            drawn = drawn.mono_title();
        }
        if let Some(line) = line {
            drawn = drawn.description_element(line);
        }
        // A folded line: its chevron last at its end, pressed whole to open or fold it.
        if let Some((open, _)) = &folds {
            drawn = drawn.toggle(*open).spacing(RowSpacing::Dense);
        }
        if let Some(leading) = leading {
            drawn = drawn.start_slot(leading);
        }
        if let Some(badge) = badge {
            drawn = drawn.title_extra(badge);
        }
        if let Some(chip) = chip {
            // (A plan or "API key" stays whole; a name someone gave gives way before the title.)
            drawn = if long_chip { drawn.title_extra_shrinks(chip) } else { drawn.title_extra(chip) };
        }

        // Why it can't be changed from here, in the box's words: drawn, never hidden.
        if let Some(why) = why {
            drawn = drawn.below(why);
        }
        if let Some(notice) = notice {
            drawn = drawn.below(notice);
        }
        if let Some(problem) = problem {
            drawn = drawn.below(problem);
        }
        if !troubles.is_empty() {
            // (Under all of the row, close to it: its buttons end where the row does.)
            drawn = drawn.leads(div().mt(-space::S2).flex().flex_col().gap(space::S1).children(troubles), indent);
        } else if let Some(flow) = flow {
            drawn = drawn.leads(flow, indent);
        }
        if let Some(tags) = tags {
            drawn = drawn.end_slot(tags);
        }
        if let Some(aside) = aside {
            drawn = drawn.end_slot(aside);
        }
        if let Some((words, icon)) = standing {
            drawn = drawn.title_extra(
                div().debug_selector(move || standing_selector).flex_none().flex().items_center().gap(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted)
                    .children(icon.map(|icon| Icon::new(icon).size(IconSize::Nav).color(c.text_muted))).child(words),
            );
        }
        if let Some(control) = control {
            if indent == px(0.) && !everywhere {
                drawn = drawn.end_under_when_narrow();
            }
            drawn = drawn.end_slot(div().flex_none().max_w(px(360.)).child(control));
        }
        if ready {
            drawn = drawn.end_slot(div().debug_selector(move || ready_selector).flex_none().child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success)));
        }
        drawn = match presses {
            Some((act, true)) => drawn.opens(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))),
            Some((act, false)) => drawn.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))),
            None => drawn,
        };
        drawn.into_any_element()
    }

    /// A group's own heading: its title, how many beside it, and its Add… at the end.
    fn heading(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, title, detail, aside, control, .. } = row;
        let control = self.control(&key, control, cx);
        if key=="vault-back" {
            return div().pt(space::S6).flex().child(control).into_any_element();
        }
        if matches!(key.as_str(),"row-items-heading"|"vault-name") && self.section()=="vault" {
            return div().pt(space::S8).flex().items_center().gap(space::S2)
                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Title).medium().text_color(cx.theme().colors.text).child(title))
                .child(control).into_any_element();
        }
        // (What its button is about: "2 updates".)
        let words = (!detail.is_empty()).then(|| {
            let selector = format!("{key}-words");
            div().debug_selector(move || selector).flex_none().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(detail)
        });
        let control = div().flex().items_center().gap(space::S2).children(words).child(control);
        let mut heading = ListHeader::new(SharedString::from(key.clone()), title).selector(key).end_slot(control);
        if let Some(count) = aside {
            heading = heading.count(count);
        }
        heading.into_any_element()
    }

    /// Over a list's card: its filters on the left, its search on the right.
    fn above(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, control, chips, .. } = row;
        if key=="row-items" && self.section()=="vault" {
            return div().pt(space::S5).pb(space::S2).child(self.control(&key,control,cx)).into_any_element();
        }
        let chips: Vec<AnyElement> = chips.into_iter().enumerate().map(|(ix, Chip { label, on, act })| {
            kuvo_ui::small::FilterChip::new(format!("{key}-chip-{ix}"), label).on(on).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element()
        }).collect();
        let search = matches!(control, Control::Field { .. }).then(|| div().w(px(220.)).flex_none().child(self.control(&key, control, cx)));
        let selector = key.clone();
        div()
            .id(SharedString::from(format!("{key}-above")))
            .debug_selector(move || format!("{selector}-above"))
            .pb(space::S2)
            .flex()
            .items_center()
            .gap(space::S1)
            .children(chips)
            .child(div().flex_1().min_w(space::S4))
            .children(search)
            .into_any_element()
    }

    /// A list with nothing in it yet: the empty state, a dashed box of its own, its first steps under its words.
    fn alone(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, detail, control, .. } = row;
        let control = self.control(&key, control, cx);
        Empty::new(SharedString::from(key.clone()), detail).selector(key).action(control).boxed().into_any_element()
    }

    /// The row that adds one to its card, pressed whole: it opens its menu, or does its one thing.
    fn add_row(&mut self, row: Row, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, title, control, .. } = row;
        let c = cx.theme().colors.clone();
        let drawn = ListRow::add(SharedString::from(key.clone()), title).selector(key.clone()).in_card(first, last);
        let step = match control {
            Control::Steps(mut steps) => steps.pop(),
            Control::Busy(_) => return drawn.status_mark(spinner(SharedString::from(format!("{key}-busy")), IconSize::Nav, c.text_muted)).into_any_element(),
            _ => None,
        };
        match step {
            Some(Step { act: Some(act), .. }) => drawn.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
            Some(Step { picks, .. }) if picks.iter().any(|pick| pick.act.is_some()) => {
                let this = cx.entity().downgrade();
                PopoverMenu::row(SharedString::from(format!("{key}-popover")), drawn, move |_, cx| picks_menu(&picks, &this, cx)).into_any_element()
            }
            // (Off while its computer can't be reached.)
            _ => div().opacity(0.6).child(drawn).into_any_element(),
        }
    }

    /// A choice whose words matter: each option a row of its card, the one picked by its radio;
    /// under them who changed it, or what it waits for.
    fn options(&mut self, row: Row, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, control: Control::Options(picks), said, detail, why, .. } = row else { return div().into_any_element() };
        let mut under: Vec<AnyElement> = Vec::new();
        if !detail.is_empty() {
            under.push(div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(detail).into_any_element());
        }
        under.extend(said.map(|said| said_line(&key, said, cx)));
        under.extend(why.map(|why| Empty::new(SharedString::from(format!("{key}-why")), why).icon(IconName::Info).reason().into_any_element()));
        let count = picks.len();
        let options: Vec<AnyElement> = picks.into_iter().enumerate().map(|(ix, pick)| {
            let option = ListRow::option(SharedString::from(format!("{key}-{}", pick.id)), pick.title, pick.chosen).description(pick.line.unwrap_or_default())
                .in_card(first && ix == 0, last && ix + 1 == count && under.is_empty());
            match pick.act {
                // (Picked already: nothing to do.)
                Some(act) if !pick.chosen => option.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
                Some(_) => option.into_any_element(),
                None => div().opacity(0.6).child(option).into_any_element(),
            }
        }).collect();
        let under = (!under.is_empty()).then(|| ListRow::new(SharedString::from(format!("{key}-under")), "").body(div().flex().flex_col().gap(space::S1).children(under)).spacing(RowSpacing::Dense).in_card(false, last));
        let selector = key.clone();
        div().id(SharedString::from(key)).debug_selector(move || selector).role(gpui::Role::RadioGroup).aria_label(row.title).flex().flex_col().children(options).children(under).into_any_element()
    }

    /// Buttons, each as the box styles it; one with a menu opens it (Add…'s kinds), each kind with
    /// its icon and a line above what's set apart.
    fn steps(&mut self, key: &str, steps: Vec<Step>, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let buttons: Vec<AnyElement> = steps.into_iter().map(|step| {
            if let Some(signing_in) = self.signing_in(step.act.as_ref()) {
                return signing_in;
            }
            let more=step.label=="…";
            let suffix=if more {"more".to_owned()} else {step.label.to_lowercase().replace([' ', '…'], "-").trim_end_matches('-').to_owned()};
            let id=SharedString::from(format!("{key}-{suffix}"));
            let leads = step.act.as_ref().map_or(kuvo_ui::Leads::Here, Act::leads);
            let button = if more {
                Button::icon_only(id.clone(), IconName::More, "More")
            } else {
                Button::new(id.clone(), step.label).when_some(step.icon.or((key == "row-items-heading" && suffix == "add").then_some(IconName::Plus)), |button, icon| button.icon(icon))
            }.size(ButtonSize::Row).leads(leads);
            let button = match step.style {
                Style::Primary => button.primary(),
                Style::Quiet => button.ghost().quiet(),
                Style::Removal => button.removal(),
                Style::Normal => button.outlined(),
            };
            if step.picks.is_empty() {
                return match step.act {
                    Some(act) => button.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
                    None => button.disabled(true).into_any_element(),
                };
            }
            let (picks, this) = (step.picks, this.clone());
            PopoverMenu::button(SharedString::from(format!("{id}-popover")), button, move |_, cx| picks_menu(&picks, &this, cx))
            .align_right()
            .into_any_element()
        }).collect();
        div().flex().items_center().gap(space::S2).children(buttons).into_any_element()
    }

    /// A row on the page itself: a group's one multi-line field, full width.
    fn bare_row(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, why, control, notice, .. } = row;
        let selector = key.clone();
        let notice = notice.map(|(words, _)| div().pt(space::S2).child(kuvo_ui::Notice::inline(format!("{key}-notice"), kuvo_ui::Tone::Warning, words)));
        let why = why.map(|why| Empty::new(SharedString::from(format!("{key}-why")), why).reason());
        let field = self.field(&key).cloned();
        let body: AnyElement = match (field, &control) {
            (Some(field), Control::Field { save: Act::Filter, busy, .. }) => kuvo_ui::SearchField::new(format!("{key}-field"), &field).busy(busy.is_some()).into_any_element(),
            (Some(field), Control::Field { lines, busy, .. }) => {
                let mut input = kuvo_ui::TextInput::new(&field).selector(format!("{key}-field")).leaves_on_press_outside();
                if let Some((min, _)) = lines {
                    input = input.multi_line(*min);
                }
                if busy.is_some() {
                    input = input.busy(format!("{key}-busy"));
                }
                input.into_any_element()
            }
            _ => self.control(&key, control, cx),
        };
        div().id(SharedString::from(key)).debug_selector(move || selector).w_full().child(body).children(notice).children(why).into_any_element()
    }

    /// A flow the box leads for a row, under it: a spinner and the box's words while it waits, a
    /// check once done, a warning once failed; its buttons; and where it has one, the field to
    /// paste the address its page ended on.
    fn flow(&mut self, key: &str, flow: FlowDrawn, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let selector = format!("{key}-flow");
        let state: AnyElement = match flow.state {
            FlowState::Waiting => spinner(SharedString::from(format!("{key}-flow-spinner")), IconSize::Nav, c.text_muted).into_any_element(),
            FlowState::Done => Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element(),
            FlowState::Failed => Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element(),
        };
        let code = flow.code.clone().and_then(|(_, title, act)| self.code_field(key).cloned().map(|field| (field, title, act)));
        let buttons = self.buttons(&format!("{key}-flow"), flow.buttons, cx);
        div()
            .debug_selector(move || selector)
            .mt(space::S2)
            .p(space::S3)
            .rounded(radius::NAV)
            .bg(c.sunken)
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(space::S2)
                    .child(div().pt(px(2.)).flex_none().child(state))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S0_5)
                            .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(flow.title))
                            .when(!flow.line.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(flow.line))),
                    ),
            )
            .children(code.map(|(field, title, act)| {
                let go = SharedString::from(format!("{key}-flow-code-go"));
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().child(kuvo_ui::TextInput::new(&field)))
                    .child(Button::new(go, title).size(ButtonSize::Row).outlined().on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))))
            }))
            .when(!buttons.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(buttons)))
            .into_any_element()
    }

    /// A row's buttons, the one row button each: outlined, red-tinted for one that takes
    /// something away (what asks first is its confirmation, whose button is the strong red), a ›
    /// or ↗ for where it leads.
    fn buttons(&mut self, key: &str, buttons: Vec<Push>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        buttons
            .into_iter()
            .map(|push| {
                if let Some(signing_in) = self.signing_in(push.act.as_ref()) {
                    return signing_in;
                }
                let id = SharedString::from(format!("{key}-{}", push.label.to_lowercase().replace([' ', '…'], "-").trim_end_matches('-')));
                // (A Copy just used says so, with a check, for two seconds; its id stays.)
                let copied = matches!(&push.act, Some(Act::Copy(text)) if self.copied.as_ref().is_some_and(|(copied, _)| copied == text));
                let leads = push.leads();
                let button = if copied { Button::new(id, "Copied").icon(IconName::Check) } else { Button::new(id, push.label).leads(leads) }.size(ButtonSize::Row);
                let button = if push.removes { button.removal() } else { button.outlined() };
                match push.act {
                    Some(act) if key=="vault-recipient" => button.ghost().icon(IconName::Plus).on_click(cx.listener(move |this,_,window,cx|{
                        this.act(act.clone(),cx);
                        if let Some(sheet)=&this.form {sheet.update(cx,|sheet,cx|sheet.open_picker(window,cx));}
                    })).into_any_element(),
                    Some(act) => button.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
                    None => button.disabled(true).into_any_element(),
                }
            })
            .collect()
    }

    /// `parts`: before which choices a line or words go, by place.
    fn choice_menu(&self, key: &str, shown: Option<String>, choices: Vec<(String, Option<String>, Option<String>, Option<Act>, bool)>, destructive: Vec<usize>, parts: Vec<(usize, bool, Option<String>)>, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let id = SharedString::from(format!("{key}-menu"));
        // (Every choice off, its computer offline: drawn off, and it doesn't open.)
        let off = shown.is_some() && !choices.is_empty() && choices.iter().all(|(_, _, _, act, _)| act.is_none());
        // A menu of actions shows "…"; a setting's shows what's chosen (a dash for none).
        let actions = shown.is_none();
        let trigger: AnyElement = match shown {
            None => Button::icon_only(id.clone(), IconName::More, "More").ghost().size(ButtonSize::Small).into_any_element(),
            Some(shown) => kuvo_ui::Dropdown::new(id.clone(), shown).min_width(px(160.)).disabled(off).into_any_element(),
        };
        if off {
            return trigger;
        }
        let wide = choices.iter().any(|(_, line, ..)| line.is_some());
        PopoverMenu::new(SharedString::from(format!("{key}-popover")), trigger, move |_, cx| {
            let (choices, this, destructive, parts) = (choices.clone(), this.clone(), destructive.clone(), parts.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(match (wide, actions) { (true, false) => 420., (true, true) => 300., (false, _) => 240. })).check_at_end();
                for (ix, (label, line, mark, act, checked)) in choices.into_iter().enumerate() {
                    let this = this.clone();
                    let mut entry = MenuEntry::new(label).checked(checked);
                    let (parted, heading) = parts.iter().find(|(at, ..)| *at == ix).map_or((false, None), |(_, line, heading)| (*line, heading.clone()));
                    let removes = destructive.contains(&ix);
                    if ix > 0 && (parted || removes && !destructive.contains(&(ix - 1))) { menu = menu.separator(); }
                    if let Some(heading) = heading { menu = menu.header(heading); }
                    if removes {
                        entry = entry.destructive();
                    }
                    if let Some(mark) = mark {
                        entry = entry.mark(mark);
                    }
                    entry = match act {
                        Some(act) => entry.on_select(move |_, cx| {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        }),
                        None => entry.disabled(true),
                    };
                    if let Some(line) = line {
                        entry = if actions { entry.description(line) } else { entry.detail(line) };
                    }
                    menu = menu.entry(entry);
                }
                menu
            })
        })
        .align_right()
        .into_any_element()
    }

    fn control(&mut self, key: &str, control: Control, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        match control {
            Control::None => div().into_any_element(),
            Control::Text(words) => div().text_ui(TypeSize::Body).text_color(c.text_muted).child(words).into_any_element(),
            Control::Busy(words) => {
                let label = format!("{key}-busy-label");
                div().flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted)
                    .child(spinner(SharedString::from(format!("{key}-busy")), IconSize::Nav, c.text_muted))
                    .child(div().id(SharedString::from(label.clone())).debug_selector(move || label).child(words).pulsing())
                    .into_any_element()
            }
            Control::Switch { on, act } => {
                let this = cx.entity().downgrade();
                let switch = Switch::new(SharedString::from(format!("{key}-switch")), on).disabled(act.is_none());
                match act {
                    Some(act) => switch
                        .on_change(move |_, _, cx| {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        })
                        .into_any_element(),
                    None => switch.into_any_element(),
                }
            }
            // A model the box describes: the model picker over its choices (one that isn't a
            // model, the box's "automatic", ahead of them); a pick goes as the row's change.
            Control::ModelChoice { shown, choices, chosen, at } => {
                let level = super::defaults::level_of(&at);
                let this = cx.entity().downgrade();
                let open = move |window: &mut gpui::Window, cx: &mut gpui::App| {
                    let catalog = super::form::choice_catalog(&choices, &chosen);
                    let current = choices.iter().find(|choice| choice.id == chosen).and_then(|choice| choice.model.clone()).map(|model| kuvo_box::typed::ModelRef { provider_id: model.provider_id, id: model.id, variant: None });
                    let (this, choices, at) = (this.clone(), choices.clone(), at.clone());
                    let session = level.and_then(|level| Some((level, this.upgrade()?)));
                    let ahead: Vec<String> = super::form::unmodelled(&choices).map(|choice| choice.id.clone()).collect();
                    let (unset, unset_at, section) = (this.clone(), at.clone(), at.section.clone());
                    cx.new(|cx| {
                        let picker = crate::model_picker::ModelPicker::new(
                            std::sync::Arc::new(catalog),
                            None,
                            current,
                            None,
                            std::rc::Rc::new(move |picked: Option<kuvo_box::typed::ModelRef>, _, cx| {
                                let pick = choices.iter().find(|choice| match (&choice.model, &picked) {
                                    (Some(model), Some(picked)) => model.provider_id == picked.provider_id && model.id == picked.id,
                                    (None, None) => true,
                                    _ => false,
                                });
                                let Some(pick) = pick else { return };
                                this.update(cx, |this, cx| this.pick_choice(&at, &pick.id, cx)).ok();
                            }),
                            window,
                            cx,
                        )
                        .on_unset(std::rc::Rc::new(move |ix, _, cx| {
                            let Some(pick) = ahead.get(ix) else { return };
                            unset.update(cx, |this, cx| this.pick_choice(&unset_at, pick, cx)).ok();
                        }));
                        match session {
                            Some((level, view)) => super::defaults::with_thinking(picker, section, level, view, cx),
                            None => picker,
                        }
                    })
                };
                crate::model_picker::setting_button(key, shown, open, cx)
            }
            // (More than fit beside the row's words go on under each other, from its end.)
            Control::Buttons(buttons) => div().flex().flex_wrap().justify_end().gap(space::S2).children(self.buttons(key, buttons, cx)).into_any_element(),
            Control::Field { more, lines, unit, save, browse, picks, busy, .. } => {
                let field = self.field(key).cloned();
                let selector = format!("{key}-field");
                let search = matches!(save, Act::Filter);
                let stacked = lines.is_some();
                // In the field, at its end: a change on its way, common values to pick, a folder to
                // choose.
                let picks = (!picks.is_empty()).then(|| {
                    let choices = picks.into_iter().map(|push| (push.label, None, push.act, false)).collect();
                    self.picks_menu(&format!("{key}-picks"), choices, cx)
                });
                let browse = browse.map(|act| {
                    Button::icon_only(SharedString::from(format!("{key}-browse")), IconName::Folder, "Choose a Folder…").ghost().size(ButtonSize::Small).tooltip("Choose a Folder…").on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element()
                });
                let width = px(if stacked || browse.is_some() { 320. } else if unit.is_some() { 150. } else { 260. });
                let input: AnyElement = match field {
                    // (Its field is made as the row is first read; until then, its room.)
                    None => div().w(width).h(kuvo_ui::input::FIELD_HEIGHT).into_any_element(),
                    Some(field) if search => kuvo_ui::SearchField::new(selector, &field).busy(busy.is_some()).into_any_element(),
                    Some(field) => {
                        // A press anywhere else leaves it (it's saved then), as on any page.
                        let mut input = kuvo_ui::TextInput::new(&field).selector(selector).width(width).leaves_on_press_outside();
                        if let Some((min, _)) = lines {
                            input = input.multi_line(min);
                        }
                        if let Some(unit) = unit {
                            input = input.unit(unit);
                        }
                        if busy.is_some() {
                            input = input.busy(format!("{key}-busy"));
                        }
                        for end in picks.into_iter().chain(browse) {
                            input = input.trailing(end);
                        }
                        input.into_any_element()
                    }
                };
                div().flex().items_center().when(search, |d| d.w_full()).gap(space::S2).child(input).children(self.buttons(key, more, cx)).into_any_element()
            }
            Control::Segments(choices) => {
                let this = cx.entity().downgrade();
                kuvo_ui::Segmented::new(format!("{key}-segments"))
                    .segments(choices.into_iter().enumerate().map(|(ix, (label, act, chosen))| {
                        let segment = kuvo_ui::Segment::new(label).id(format!("{key}-segment-{ix}")).selected(chosen);
                        let this = this.clone();
                        match act {
                            Some(act) => segment.on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                            }),
                            None => segment,
                        }
                    }))
                    .into_any_element()
            }
            // (Drawn across its own card: `parts_card`.)
            Control::Parts(_) => div().into_any_element(),
            // (Drawn as rows of its card: `options`.)
            Control::Options(_) => div().into_any_element(),
            Control::Steps(steps) => self.steps(key, steps, cx),
            Control::Fold { .. } => div().into_any_element(),
            Control::Opens(act) => Button::icon_only(SharedString::from(format!("{key}-open")), IconName::ChevronRight, "Open").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
            Control::Menu { shown, choices, lines } => self.choice_menu(key, shown, choices, Vec::new(), lines.into_iter().map(|at| (at, true, None)).collect(), cx),
            Control::Themes(picks) => {
                let picks = picks.into_iter().map(|pick| {
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(Icon::new(pick.icon).size(IconSize::Nav).color(c.icon))
                        .child(self.theme_menu(&format!("{key}-{}", pick.mode), pick, cx))
                });
                div().flex().flex_wrap().justify_end().items_center().gap(space::S3).children(picks.collect::<Vec<_>>()).into_any_element()
            }
            Control::Windows(meters) => windows(key, &meters, self.now.unwrap_or_else(time::now_ms), cx),
            Control::Thing { buttons, menu, switch, busy } => {
                let menu = (!menu.is_empty()).then(|| {
                    let destructive = menu.iter().enumerate().filter_map(|(ix, push)| push.removes.then_some(ix)).collect();
                    let parts = menu.iter().enumerate().filter(|(_, push)| push.divider || push.heading.is_some()).map(|(ix, push)| (ix, push.divider, push.heading.clone())).collect();
                    let choices = menu.into_iter().map(|push| (push.label, push.detail, None, push.act, push.checked)).collect();
                    self.choice_menu(key, None, choices, destructive, parts, cx)
                });
                let switch = switch.map(|(on, act)| self.control(key, Control::Switch { on, act }, cx));
                let busy = busy.map(|words| self.control(key, Control::Busy(words), cx));
                div().flex().flex_wrap().justify_end().items_center().gap(space::S2).children(busy).children(self.buttons(key, buttons, cx)).children(menu).children(switch).into_any_element()
            }
        }
    }
}

impl SettingsView {
    /// The themes for light or for dark: pointing at one tries it, picking keeps it.
    fn theme_menu(&self, key: &str, pick: super::rows::ThemePick, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let super::rows::ThemePick { shown, choices, .. } = pick;
        let picked = choices.iter().find(|(_, _, picked, _)| *picked).map(|(id, ..)| *id);
        let trigger = kuvo_ui::Dropdown::new(SharedString::from(format!("{key}-menu")), shown).when_some(picked, |d, id| d.leading(kuvo_ui::menu::swatch_drawn(swatch(id))));
        PopoverMenu::new(SharedString::from(format!("{key}-popover")), trigger, move |_, cx| {
            let (choices, this) = (choices.clone(), this.clone());
            cx.new(|cx| {
                let ids: Vec<&'static str> = choices.iter().map(|(id, ..)| *id).collect();
                // Pointing at one (or moving to it with the keys) tries it; none puts back the one picked.
                let mut menu = Menu::new(cx).width(px(240.)).check_at_end().on_highlight(move |ix, cx| crate::yours::preview(ix.and_then(|ix| ids.get(ix).copied()), cx), cx);
                for (id, name, picked, act) in choices {
                    let this = this.clone();
                    menu = menu.entry(MenuEntry::new(name).checked(picked).swatch(swatch(id)).on_select(move |_, cx| {
                        this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                    }));
                }
                menu
            })
        })
        .align_right()
        .into_any_element()
    }

    /// A field's common values, under a small chevron at its end.
    fn picks_menu(&mut self, id: &str, choices: Vec<(String, Option<String>, Option<Act>, bool)>, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let trigger = Button::icon_only(SharedString::from(format!("{id}-menu")), IconName::ChevronDown, "Common values").ghost().size(ButtonSize::Small).into_any_element();
        PopoverMenu::new(SharedString::from(format!("{id}-popover")), trigger, move |_, cx| {
            let (choices, this) = (choices.clone(), this.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(200.));
                for (label, _, act, _) in choices {
                    let this = this.clone();
                    menu = menu.entry(match act {
                        Some(act) => MenuEntry::new(label).on_select(move |_, cx| {
                            this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                        }),
                        None => MenuEntry::new(label).disabled(true),
                    });
                }
                menu
            })
        })
        .align_right()
        .into_any_element()
    }
}

/// A step's menu: each thing it offers, with its icon and what's said of it.
fn picks_menu(picks: &[super::rows::MenuPick], this: &gpui::WeakEntity<SettingsView>, cx: &mut App) -> gpui::Entity<Menu> {
    cx.new(|cx| {
        let mut menu = Menu::new(cx).width(px(280.));
        for pick in picks {
            if pick.divider {
                menu = menu.separator();
            }
            if let Some(heading) = &pick.heading {
                menu = menu.header(heading.clone());
            }
            let mut entry = MenuEntry::new(pick.label.clone());
            if let Some(icon) = pick.icon {
                entry = entry.icon(icon);
            }
            if let Some(detail) = &pick.detail {
                entry = entry.description(detail.clone());
            }
            let this = this.clone();
            entry = match pick.act.clone() {
                Some(act) => entry.on_select(move |_, cx| {
                    this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                }),
                None => entry.disabled(true),
            };
            menu = menu.entry(entry);
        }
        menu
    })
}

/// Who changed what counts on every computer, or what it waits for, and what takes it back.
fn said_line(key: &str, said: super::rows::Said, cx: &mut Context<SettingsView>) -> AnyElement {
    let (selector, undo) = (format!("{key}-said"), format!("{key}-undo"));
    let muted = cx.theme().colors.text_muted;
    let undo = said.undo.map(|(title, act)| kuvo_ui::small::words_action(undo, title, cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)), cx));
    div().debug_selector(move || selector).flex().flex_wrap().gap_x(space::S1).text_ui(TypeSize::Small).text_color(muted).child(div().min_w_0().child(said.words)).children(undo).into_any_element()
}

/// A whole by its parts, across its card: what's left said large, one bar (this app's colour
/// first, the rest in greys, what's free the bar itself), and each part's words under it.
fn parts_card(row: &Row, parts: &[Part], first: bool, last: bool, cx: &mut Context<SettingsView>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let key = &row.key;
    let selector = |name: &str| { let id = format!("{key}-{name}"); move || id };
    let color = |ix: usize| if ix == 0 && parts.len() > 1 { c.accent } else { c.border_strong };
    let low = row.tone == Tone::Warning;
    // (Between the body's size and a page title's, as a raised card's title.)
    let title = div().flex().items_center().gap(space::S2)
        .when(low, |d| d.child(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning)))
        .child(div().debug_selector(selector("title")).text_size(kuvo_ui::theme::scaled(px(18.))).line_height(kuvo_ui::theme::scaled(px(24.))).font_weight(gpui::FontWeight::MEDIUM).text_color(c.text).child(row.title.clone()));
    // (A part too small to see still shows a sliver.)
    let bar = div().debug_selector(selector("bar")).h(px(8.)).w_full().flex().gap(px(2.)).rounded(radius::PILL).overflow_hidden().bg(c.border)
        .children(parts.iter().enumerate().filter(|(_, part)| part.share > 0.).map(|(ix, part)| {
            // (What's over the bar's ends isn't cut to their shape: the parts there have it.)
            let ends = parts.iter().take(ix + 1).map(|part| part.share).sum::<f32>() > 0.99;
            div().h_full().w(gpui::relative(part.share.clamp(0.004, 1.))).min_w(px(3.)).bg(color(ix)).when(ix == 0, |d| d.rounded_l(radius::PILL)).when(ends, |d| d.rounded_r(radius::PILL))
        }));
    let legend = div().flex().flex_wrap().gap_x(space::S5).gap_y(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).children(parts.iter().enumerate().map(|(ix, part)| {
        div().debug_selector(selector(&format!("part-{ix}"))).flex().items_center().gap(space::S1_5)
            .child(kuvo_ui::StatusDot::new(color(ix)))
            .child(format!("{} {}", part.title, part.words))
    }));
    kuvo_ui::row::card_piece(first, last, cx)
        .id(SharedString::from(key.clone()))
        .debug_selector({ let key = key.clone(); move || key })
        .px(space::S5)
        .py(space::S4)
        .flex()
        .flex_col()
        .gap(space::S3)
        .child(title)
        .child(bar)
        .child(legend)
        .when(!row.detail.is_empty(), |d| d.child(div().debug_selector(selector("line")).text_ui(TypeSize::Small).text_color(c.text_muted).child(row.detail.clone())))
        .into_any_element()
}

/// How a thing stands, beside its name: a dot of its tone and the box's words.
fn badge_of(key: &str, words: String, tone: BadgeTone, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let selector = format!("{key}-badge");
    let dot = match tone {
        BadgeTone::Good => c.success,
        BadgeTone::Warning => c.warning,
        BadgeTone::Failed => c.danger,
        BadgeTone::Busy | BadgeTone::Quiet => c.text_faint,
    };
    div()
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .items_center()
        .gap(space::S1)
        .text_ui(TypeSize::Small)
        .text_color(c.text_muted)
        .child(if tone == BadgeTone::Busy { spinner(SharedString::from(format!("{key}-badge-busy")), IconSize::Nav, c.text_muted).into_any_element() } else { kuvo_ui::small::status_dot(dot).into_any_element() })
        .child(words)
        .into_any_element()
}

impl SettingsView {
    /// A row's picture by its route, read from the computer shown (none until it's read). One that
    /// couldn't be read is tried again a while later, as the page is drawn again.
    fn logo(&mut self, route: &str, cx: &mut Context<Self>) -> Option<std::sync::Arc<gpui::Image>> {
        match self.logos.get(route) {
            Some((Some(image), _)) => return Some(image.clone()),
            Some((None, asked)) if asked.elapsed() < std::time::Duration::from_secs(30) => return None,
            _ => {}
        }
        let client = self.client.clone()?;
        self.logos.insert(route.to_owned(), (None, std::time::Instant::now()));
        let wanted = route.to_owned();
        let read = cx.background_executor().spawn(async move { client.marketplace_logo(&wanted).ok().and_then(|bytes| crate::pictures::small(bytes, 96)) });
        let route = route.to_owned();
        cx.spawn(async move |this, cx| {
            let image = read.await;
            this.update(cx, |this, cx| {
                if image.is_some() {
                    this.logos.insert(route, (image, std::time::Instant::now()));
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
        None
    }
}

fn initial(name: &str) -> AnyElement {
    kuvo_ui::AvatarFrame::new(kuvo_ui::AvatarSize::Large).child(kuvo_ui::Avatar::initial(name)).into_any_element()
}

/// Windows of use, as a ring's card shows them: each one's name, share and meter, and
/// when it starts over.
fn windows(key: &str, meters: &[Meter], now: f64, cx: &App) -> AnyElement {
    let c = cx.theme().colors.clone();
    div()
        .w(px(260.))
        .flex()
        .flex_col()
        .gap(space::S3)
        .children(meters.iter().enumerate().map(|(ix, meter)| {
            let selector = format!("{key}-window-{ix}");
            // Its colour is the box's level, as the rings'.
            let color = crate::rings::level_color(meter.level, cx);
            let words = crate::rings::level_words_color(meter.level, cx);
            let calm = matches!(meter.level, Level::Calm | Level::Unknown);
            // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
            // (The box's words; an older box's time, by the same countdown rule.)
            let resets = match meter.resets_at {
                Some(at) => kuvo_box::display_words::meter_reset(at, now)
                    .map(|time| meter.resets.clone().unwrap_or(time.words)),
                None => meter.resets.clone(),
            };
            div()
                .debug_selector(move || selector)
                .flex()
                .flex_col()
                .gap(space::S1)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::S2)
                        .text_ui(TypeSize::Small)
                        .child(div().min_w_0().truncate().text_color(c.text).child(meter.title.clone()))
                        .child(div().flex_none().text_color(if calm { c.text_muted } else { words }).child(meter.said.clone())),
                )
                .child(kuvo_ui::Meter::new(meter.share).color(color))
                .children(resets.map(|resets| {
                    let selector = format!("{key}-window-{ix}-{resets}");
                    div().debug_selector(move || selector).text_ui(TypeSize::Caption).text_color(c.text_faint).child(resets)
                }))
        }))
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some(account) = self.account_page().cloned() {
            return div().id("settings-page").debug_selector(|| "settings-account".into()).size_full().bg(c.sidebar).child(account);
        }
        // Add a Computer and Plans: your computers' view, the whole page.
        if let Some(page) = self.computers_page().cloned().filter(|_| self.side() == Side::Yours) {
            return div().id("settings-page").debug_selector(|| "settings-computers".into()).size_full().bg(c.sidebar).child(page);
        }
        // The window's own box held for its update: its settings wait under the window's notice.
        if self.side() == Side::Computer && self.computer_key().is_none() && self.home.gate().is_held() {
            return div().id("settings-page").debug_selector(|| "settings-held".into()).size_full().bg(c.sidebar);
        }
        if std::mem::take(&mut self.focus_confirm) && (self.confirm.is_some() || self.folder_picker.is_some() || self.why_skipped || self.logs.is_some()) {
            window.focus(&self.confirm_focus, cx);
        }
        if self.theme != cx.theme().id {
            self.rebuild(cx);
        }
        self.hear_blurs(window, cx);
        let loading = self.items.iter().all(|item| matches!(item, Item::Title(_, None) | Item::End | Item::Note { busy: true, .. }))
            .then(|| self.items.iter().find_map(|item| match item { Item::Note { words, busy: true, .. } => Some(words.clone()), _ => None })).flatten();
        if std::mem::take(&mut self.focus_picks) && self.picking.is_some() {
            window.focus(&self.focus, cx);
        }
        let picks_foot = self.picks_foot(PAGE_WIDTH, cx);
        let renames = self.computers_page().cloned();
        // A computer's Overview: its page is in the list (`Item::ComputerPage`); its view draws
        // only its confirm and sheets, over the page.
        let computer_page = renames.clone();
        let head = self.head.clone().map(|head| {
            let computer = self.computer_key().map(str::to_owned);
            let said = self.computers_page.clone().zip(self.head_said(cx));
            div().flex_none().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(computer_head(head, computer, said, renames, cx)))
        });
        let page = match loading {
            Some(words) => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("page-loading", words)).into_any_element(),
            None => list(self.list.clone(), cx.processor(move |this, ix, _, cx| this.item(ix, cx))).size_full().into_any_element(),
        };
        let problem = self.problem_over_the_page().map(|problem| {
            // Over the page, which starts under it, apart from what's scrolled there.
            div()
                .flex_none()
                .py(space::S4)
                .flex()
                .justify_center()
                .px(space::S8)
                .child(
                    div()
                        .debug_selector(|| "settings-problem".into())
                        .max_w(px(PAGE_WIDTH))
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(space::S3)
                        .px(space::S4)
                        .py(space::S3)
                        .rounded(radius::NAV)
                        .bg(c.card)
                        .border_1()
                        .border_color(c.danger)
                        .shadow(cx.theme().card_shadow())
                        .child(Icon::new(IconName::Warning).color(c.danger))
                        .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(problem))
                        .child(Button::icon_only("settings-problem-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                            this.problem = None;
                            cx.notify();
                        }))),
                )
        });
        let confirm = self.confirm.clone().map(|confirm| {
            let card = kuvo_ui::ConfirmDialog::new("settings-confirm", confirm.title, confirm.button)
                .message(confirm.body)
                .calm(confirm.calm)
                .track_focus(&self.confirm_focus)
                .on_cancel(crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                    this.confirm = None;
                    cx.notify();
                }))
                .on_confirm(crate::overlay::closing(cx, |this: &mut Self, _, cx| this.confirmed(cx)))
                .into_any_element();
            sheet_keyed(card, "settings-confirm", crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.confirm = None;
                cx.notify();
            }), cx)
        });
        let folder_picker = self.folder_picker.clone().map(|picker| {
            let up = picker.folder.as_ref().and_then(|folder| folder.parent.clone().filter(|parent| *parent != folder.path)).or_else(|| picker.back.clone());
            let mut up_button = Button::icon_only("settings-folder-parent", IconName::ArrowUp, "Parent folder")
                .ghost()
                .size(ButtonSize::Small)
                .disabled(up.is_none());
            if let Some(parent) = up {
                up_button = up_button.on_click(cx.listener(move |this, _, _, cx| this.browse_folder(parent.clone(), cx)));
            }
            let unread = picker.problem.is_some();
            // The folders in it, a pick list in the sheet: each opens the next folder down.
            let list = kuvo_ui::PickerList::new("settings-folder-list").inline().max_height(px(280.));
            let body: AnyElement = if let Some(problem) = picker.problem {
                let path = picker.path.clone();
                CouldntLoad::new("settings-folder-list-failed", problem)
                    .on_retry(cx.listener(move |this, _, _, cx| this.browse_folder(path.clone(), cx))).dense().into_any_element()
            } else if let Some(folder) = &picker.folder {
                list.items(folder.folders.iter().enumerate().map(|(ix, named)| {
                    let path = named.path.clone();
                    kuvo_ui::PickerItem::new(format!("settings-folder-{ix}"), named.name.clone())
                        .leading_icon(if named.repository { IconName::Branch } else { IconName::Folder })
                        .trailing(kuvo_ui::OpensMark::new())
                        .on_click(cx.listener(move |this, _, _, cx| this.browse_folder(path.clone(), cx)))
                }))
                .empty("No folders in here.").into_any_element()
            } else {
                list.loading("Reading this folder…").into_any_element()
            };
            let ready = picker.folder.is_some();
            // New Folder…: where the computer makes one by its name, once the folder's read.
            let offers_new = ready && !unread && self.client.as_ref().is_some_and(kuvo_box::BoxClient::makes_folders);
            let new_folder = self.new_folder.as_mut().filter(|_| offers_new).map(|new| new.row("settings-new-folder", window, cx));
            let new_button = (offers_new && new_folder.is_none()).then(|| {
                Button::new("settings-folder-new", "New Folder…").ghost().on_click(cx.listener(|this, _, _, cx| this.open_new_folder(cx)))
            });
            // (A row with no field of its own to empty goes back to its usual folder here.)
            let usual = (picker.words.button.is_some() && !picker.words.clear.is_empty() && picker.at.original.as_ref().and_then(serde_json::Value::as_str).is_some_and(|path| !path.is_empty())).then(|| {
                let at = picker.at.clone();
                Button::new("settings-folder-usual", picker.words.clear.clone()).ghost().on_click(cx.listener(move |this, _, _, cx| {
                    this.folder_picker = None;
                    this.act(Act::Change { at: at.clone(), value: serde_json::json!(""), asked: false }, cx);
                }))
            });
            let starts = (new_button.is_some() || usual.is_some()).then(|| div().flex().items_center().gap(space::S1).children(new_button).children(usual));
            let at = picker.at;
            let for_form = picker.for_form.clone();
            let path = picker.path.clone();
            let card = kuvo_ui::Modal::new("settings-folder-picker", picker.words.choose.trim_end_matches('…').to_owned())
                .width(kuvo_ui::ModalWidth::Large)
                .track_focus(&self.confirm_focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.new_folder = None;
                        this.folder_picker = None;
                        cx.notify();
                    }
                }))
                .description(picker.words.message)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(up_button)
                        .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                        .child(div().flex_1().min_w_0().child(kuvo_ui::PathLine::new(picker.path).strong())),
                )
                .children(new_folder)
                .child(body)
                .when_some(starts, |d, starts| d.footer_start(starts))
                .button(Button::new("settings-folder-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                    this.folder_picker = None;
                    cx.notify();
                })))
                .button(Button::new("settings-folder-choose", picker.words.prompt).primary().disabled(!ready).on_click(cx.listener(move |this, _, _, cx| {
                    this.folder_picker = None;
                    match (&for_form, this.form().cloned()) {
                        (Some(field), Some(form)) => form.update(cx, |form, cx| form.chose_folder(field, &path, cx)),
                        // (Its form closed meanwhile: nothing to put it in.)
                        (Some(_), None) => {}
                        (None, _) => this.act(Act::Change { at: at.clone(), value: serde_json::json!(path), asked: false }, cx),
                    }
                    cx.notify();
                })))
                .into_any_element();
            sheet_keyed(card, "settings-folder-picker", crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.folder_picker = None;
                cx.notify();
            }), cx)
        });
        // (A click outside one with something typed in it keeps it: only an untouched one goes.)
        let form = self.form().cloned().map(|form| {
            let cancel = form.clone();
            sheet_keyed(form.clone().into_any_element(), ("form", form.entity_id().as_u64()), move |_, cx| cancel.update(cx, |this, cx| this.dismissed(cx)), cx)
        });
        let vault_sheet = self.vault_sheet().cloned().map(|sheet| {
            let close = sheet.clone();
            sheet_keyed(sheet.clone().into_any_element(), ("vault-sheet", sheet.entity_id().as_u64()), move |_, cx| close.update(cx, |this, cx| this.dismissed(cx)), cx)
        });
        let logs = self.logs.as_ref().map(|preview| {
            let close = |this: &mut SettingsView, cx: &mut Context<SettingsView>| {
                this.logs = None;
                cx.notify();
            };
            let card = kuvo_ui::Modal::new("settings-logs", format!("Logs from {}", preview.computer))
                .bars()
                .width(kuvo_ui::ModalWidth::Wide)
                .max_h(window.viewport_size().height - space::S6 * 2.)
                .track_focus(&self.confirm_focus)
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        close(this, cx);
                    }
                }))
                .child(crate::panel::files::text_preview("Kuvo Logs.txt", &preview.text, preview.text.lines().count(), cx))
                .when_some(preview.save_problem.clone(), |card, error| card.footer_top(div().text_ui(TypeSize::Small).text_color(c.danger).child(error)))
                .button(Button::new("settings-logs-save", "Save a Copy…").on_click(cx.listener(|this, _, _, cx| this.save_logs(cx))))
                .button(Button::new("settings-logs-done", "Done").primary().on_click(cx.listener(move |this, _, _, cx| close(this, cx))))
                .into_any_element();
            sheet_keyed(card, "settings-logs", crate::overlay::closing(cx, move |this: &mut Self, _, cx| close(this, cx)), cx)
        });
        // COMPAT(2027-03-11): what the user's betas kept or wrote, read so updating from one loses nothing.
        // Why some of Kuvo 0.7's sign-ins stayed in the Keychain: each, and the box's reason.
        let why_skipped = self.why_skipped.then(|| self.old_sign_ins.clone()).flatten().map(|said| {
            let close = |this: &mut SettingsView, cx: &mut Context<SettingsView>| {
                this.why_skipped = false;
                cx.notify();
            };
            let rows = said.skipped.iter().enumerate().map(|(ix, skipped)| {
                let name = match &skipped.username {
                    Some(username) => format!("{} · {username}", skipped.site),
                    None => skipped.site.clone(),
                };
                div()
                    .py(space::S2)
                    .when(ix > 0, |d| d.relative().child(kuvo_ui::Divider::row_edge(px(0.)).top_0()))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(skipped.why.clone()))
            });
            let count = said.skipped.len();
            let title = if count == 1 { "1 Sign-in Stayed in the Keychain".to_owned() } else { format!("{count} Sign-ins Stayed in the Keychain") };
            let card = kuvo_ui::Modal::new("settings-why-skipped", title)
                .width(kuvo_ui::ModalWidth::Large)
                .track_focus(&self.confirm_focus)
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        close(this, cx);
                    }
                }))
                .child(div().id("settings-why-skipped-list").max_h(px(320.)).overflow_y_scroll().flex().flex_col().children(rows))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Nothing was taken out of the Keychain for these. Add them by hand if you need them."))
                .button(Button::new("settings-why-skipped-done", "Done").primary().on_click(cx.listener(move |this, _, _, cx| close(this, cx))))
                .into_any_element();
            sheet_keyed(card, "settings-why-skipped", crate::overlay::closing(cx, move |this: &mut Self, _, cx| close(this, cx)), cx)
        });
        div()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .relative()
            .size_full()
            // (A section drawn alone sits on the page of the area it's in.)
            .bg(c.sidebar)
            .when(self.picks_foot.is_some(), |d| {
                d.track_focus(&self.focus).on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" && this.picking.is_some() {
                        cx.stop_propagation();
                        this.close_picks(cx);
                    }
                }))
            })
            .child(div().size_full().flex().flex_col().children(problem).children(head).child(div().flex_1().min_h_0().child(page)).children(picks_foot))
            .children(form)
            // (Over the form it's asked from.)
            .children(confirm)
            .children(vault_sheet)
            .children(folder_picker)
            .children(why_skipped)
            .children(logs)
            .children(computer_page)
    }
}

/// A sheet over the window, on a dimmed backdrop that takes the clicks.
pub(crate) fn sheet(content: AnyElement, dismiss: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    sheet_keyed(content, "sheet-content", dismiss, cx)
}

fn sheet_keyed(content: AnyElement, id: impl Into<gpui::ElementId>, dismiss: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let card = div().id((id.into(), "settings-sheet-content")).debug_selector(|| "settings-sheet-content".into()).occlude().child(content).animate_in(Direction::FromTop, true);
    crate::overlay::sheet("settings-sheet", card, dismiss, cx)
}

/// What a computer's head says under its name: what it runs and what's at work, or how it stands.
fn head_line(page: gpui::Entity<crate::computers::ComputersView>, said: crate::computers::Head, retry: Option<gpui::Div>, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let dot = || div().text_color(c.text_faint).child("·");
    let words = (!said.words.is_empty()).then(|| div().debug_selector(|| "computer-head-line".into()).when(said.urgent, |d| d.text_color(c.danger)).child(said.words.clone()));
    let first = words.is_none();
    let work = said.work.map(|(words, opens)| match opens {
        true => div().debug_selector(|| "computer-head-work".into()).child(
            Button::new("computer-head-work", words).ghost().hanging().regular().size(ButtonSize::Small).label_size(TypeSize::Body).label_color(c.accent_text)
                .on_click(move |_, _, cx| page.update(cx, |page, cx| page.show_sessions(cx))),
        ),
        false => div().debug_selector(|| "computer-head-work".into()).child(words),
    });
    let asking = said.asking.map(|words| {
        div().debug_selector(|| "computer-head-asking".into()).flex().items_center().gap(space::S2).child(spinner("computer-head-spin", IconSize::SMALL, c.text_muted)).child(words)
    });
    let after: Vec<gpui::Div> = work.into_iter().chain(asking).chain(retry).collect();
    div()
        .min_h(ButtonSize::Small.height())
        .flex()
        .items_center()
        .gap(space::S2)
        .text_ui(TypeSize::Body)
        .text_color(c.text_muted)
        .children(words)
        .children(after.into_iter().flat_map(|part| [(!first).then(dot), Some(part)]).flatten())
        .into_any_element()
}

/// What can be done with the computer itself, beside its name: another name, and taking it away.
fn head_menu(page: gpui::Entity<crate::computers::ComputersView>, menu: Vec<crate::computers::HeadAction>) -> AnyElement {
    let trigger = Button::icon_only("computer-menu", IconName::More, "Rename or remove").ghost().size(ButtonSize::Small);
    let menu = PopoverMenu::new("computer-menu-popover", trigger, move |_, cx| {
        let (page, menu) = (page.clone(), menu.clone());
        cx.new(|cx| {
            let mut drawn = Menu::new(cx).width(px(200.));
            for (ix, action) in menu.into_iter().enumerate() {
                if action.removes && ix > 0 {
                    drawn = drawn.separator();
                }
                let page = page.clone();
                let offered = action.offered();
                let mut entry = MenuEntry::new(action.label).disabled(!offered);
                if action.removes {
                    entry = entry.destructive();
                }
                if let Some(why) = action.why {
                    entry = entry.description(why);
                }
                drawn = drawn.entry(entry.on_select(move |_, cx| page.update(cx, |page, cx| page.press_menu(action.id, cx))));
            }
            drawn
        })
    });
    div().debug_selector(|| "computer-menu".into()).flex_none().child(menu.align_right()).into_any_element()
}

/// A computer's page head: its name and what it is, then its tabs along the top.
fn computer_head(head: super::Head, computer: Option<String>, said: Option<(gpui::Entity<crate::computers::ComputersView>, crate::computers::Head)>, renames: Option<gpui::Entity<crate::computers::ComputersView>>, cx: &mut Context<SettingsView>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let super::Head { name, tabs, open, line, retry } = head;
    let tabbed = !tabs.is_empty();
    // (On its page, its name is changed in place.)
    let renaming = renames.as_ref().and_then(|page| page.read(cx).renaming_field());
    let menu = renames.as_ref().filter(|_| renaming.is_none()).map(|page| (page.clone(), page.read(cx).head_menu())).filter(|(_, menu)| !menu.is_empty());
    let name: AnyElement = match (renaming, renames.clone()) {
        (Some((field, busy)), Some(page)) => {
            let (save, cancel) = (page.clone(), page);
            div()
                .debug_selector(|| "rename-editor".into())
                .flex()
                // (Beside the field, also with what's wrong with the name under it.)
                .items_start()
                .gap(space::S2)
                .child(div().w(px(280.)).child(field))
                .child(div().h(ButtonSize::Medium.height()).flex().items_center().debug_selector(|| "rename-save".into()).child(Button::new("rename-save", "Save").primary().size(ButtonSize::Small).loading(busy).disabled(busy).on_click(move |_, _, cx| save.update(cx, |page, cx| page.save_rename(cx)))))
                .child(div().h(ButtonSize::Medium.height()).flex().items_center().debug_selector(|| "rename-cancel".into()).child(Button::new("rename-cancel", "Cancel").size(ButtonSize::Small).disabled(busy).on_click(move |_, _, cx| cancel.update(cx, |page, cx| page.cancel_rename(cx)))))
                .into_any_element()
        }
        _ => div().debug_selector(|| "computer-head-name".into()).min_w_0().truncate().text_ui(TypeSize::Title).medium().text_color(c.text).child(name).into_any_element(),
    };
    // (Under its name: the quiet line while it isn't answering, #994.)
    let retry = retry.map(|label| {
        div().debug_selector(|| "settings-stale-retry".into()).child(
            Button::new("settings-stale-retry", label).ghost().hanging().regular().size(ButtonSize::Small).label_size(TypeSize::Body).label_color(c.accent_text)
                .on_click(cx.listener(|this, _, _, cx| this.try_again(cx))),
        )
    });
    let line = line.map(|(line, retrying)| crate::stale::bar("settings-stale", &line, retrying, cx.listener(|this, _, _, cx| this.try_again(cx)), cx));
    let tabs = tabs.into_iter().map(|(id, title)| {
        let place = box_key(computer.as_deref().unwrap_or_default(), &id);
        kuvo_ui::Tab::new(format!("settings-tab-{id}"), title)
            .selected(id == open)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Pick { place: place.clone(), record: true })))
    });
    div()
        .debug_selector(|| "settings-title".into())
        .pt(space::S8)
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(
            div().flex().flex_col().gap(space::S1)
                .child(div().min_h(ButtonSize::Medium.height()).flex().items_center().gap(space::S2)
                    .child(div().flex_1().min_w_0().flex().items_center().child(name))
                    .children(menu.map(|(page, menu)| head_menu(page, menu))))
                .children(said.map(|(page, said)| head_line(page, said, retry, cx))),
        )
        .children(line)
        .children(tabbed.then(|| kuvo_ui::UnderlineTabs::new("settings-tabs").tabs(tabs)))
        .into_any_element()
}

/// A theme's picture in the theme menus: its own surface, edge and accent.
fn swatch(id: &str) -> kuvo_ui::menu::Swatch {
    let theme = kuvo_ui::Theme::named(id, kuvo_ui::Appearance::Light);
    let c = &theme.colors;
    kuvo_ui::menu::Swatch { fill: c.surface, edge: c.border_strong, dot: c.accent }
}
