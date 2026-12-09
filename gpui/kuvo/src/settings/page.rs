//! Drawing Settings: a side's sidebar (whose it is, its search, its sections, the row to the other
//! side) and a page (its title, quiet group
//! labels, a card of rows for each group, each row's name and line on the left and its control on
//! the right), with what the box refused over it, a confirm, or the sign-in sheet.

use kuvo_ui::motion::{MotionExt as _, Direction};
use gpui::{
    AnyElement, App, AppContext as _, Context, Focusable as _, Hsla, InteractiveElement, IntoElement, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Window, div, list,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::Level;
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextRole, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu},
    row::{NavRow, SectionHeader},
    small::{Switch, spinner},
    theme::{APCA_FAINT, APCA_MARK, ensure_minimum_contrast, radius, space},
};

use super::rows::{Act, Chip, Control, FlowDrawn, Layout, Leading, Levels, Meter, Part, Push, Row, Step, Style, Tone};
use kuvo_box::settings_pages::{BadgeTone, FlowState};
use super::{AddMachine, Item, PAGE_WIDTH, Pick, SettingsView, Side, box_key, yours_key};
use crate::areas::Reading;
use crate::time;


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
        for entry in self.entries(Side::Yours) {
            let selector = format!("setting-{}", entry.id);
            let place = yours_key(&entry.id);
            let row = NavRow::new(SharedString::from(selector.clone()), entry.title.clone()).icon(entry.icon).on_click(cx.listener(move |this, _, _, cx| {
                this.leave_search(cx);
                cx.emit(Pick { place: place.clone(), record: true });
            }));
            rows.push(nav(selector, row, open.as_deref() == Some(entry.id.as_str())));
        }
        // Your computers, each once.
        let shown = (self.side() == Side::Computer).then(|| self.computer_key().map(str::to_owned));
        let computers = self.listed_computers();
        if !computers.is_empty() {
            rows.push(div().pt(space::S2).child(SectionHeader::new("settings-computers", "Computers")).into_any_element());
        }
        let here = self.this_box().to_owned();
        // (A sandbox still being made isn't a computer yet: nothing of it to open here.)
        for computer in computers.into_iter().filter(|computer| !computer.key.starts_with("sandbox:")) {
            let key = (!computer.here).then(|| computer.key.clone());
            let is_shown = shown.as_ref() == Some(&key);
            let open = is_shown && !searching;
            let row_bg = open.then(|| c.sidebar.blend(c.selected));
            let reached = computer.here || computer.reach == "connected" && !computer.is_older();
            let name = if computer.here { here.clone() } else { computer.name.clone() };
            let getting_ready = computer.sandbox.as_ref().is_some_and(|sandbox| sandbox.getting_ready());
            let selector = format!("settings-computer-{}", if computer.here { "here" } else { computer.key.as_str() });
            let place = box_key(key.as_deref().unwrap_or_default(), "");
            // (What its dot means on hover, as the computer's own dot says it.)
            let words = crate::computers::dot_words(&computer);
            let dot_color = if reached { c.success } else { c.text_faint };
            let dot_color = row_bg.map_or(dot_color, |bg| ensure_minimum_contrast(dot_color, bg, APCA_MARK));
            let away_color = row_bg.map_or(c.text_faint, |bg| ensure_minimum_contrast(c.text_faint, bg, APCA_FAINT));
            let dot = div()
                .id(SharedString::from(format!("{selector}-dot-mark")))
                .debug_selector({ let selector = selector.clone(); move || format!("{selector}-dot") })
                .size(px(7.))
                .rounded(radius::PILL)
                .bg(dot_color)
                .when(!words.is_empty(), |dot| dot.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx)));
            let row = NavRow::new(SharedString::from(selector.clone()), name)
                .icon(crate::computers::system_icon(&computer))
                .muted(!reached)
                .trailing(div().flex().items_center().gap(space::S2).when(!reached, |d| d.child(div().text_role(TextRole::Meta).text_color(away_color).child(if getting_ready { "getting ready".to_owned() } else { crate::computers::state_word(&computer) }))).child(dot))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.leave_search(cx);
                    cx.emit(Pick { place: place.clone(), record: true });
                }));
            rows.push(nav(selector, row, open));
        }
        let add = NavRow::new("settings-add-machine", "Add a Computer…").icon(IconName::Plus).muted(true).on_click(cx.listener(|_, _, _, cx| cx.emit(AddMachine)));
        rows.push(div().debug_selector(|| "settings-add-machine".into()).child(add).into_any_element());
        let quiet = |words: String| div().px(space::S2).pt(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element();
        if let Some(why) = self.sections_problem() {
            let name = self.computer_name();
            rows.push(div().debug_selector(|| "settings-sections-problem".into()).child(quiet(format!("{name}’s settings couldn’t be read: {why}"))).into_any_element());
        }
        div()
            .id("settings-sidebar")
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div().flex_none().px(space::S3).pt(space::S3).pb(space::S3).flex().flex_col().gap(space::S2)
                    .child(div().debug_selector(|| "settings-yours-title".into()).pl(space::S1).h(px(36.)).flex().items_center().text_role(TextRole::PaneTitle).text_color(c.text).child("Settings"))
                    .child(
                        div()
                            .debug_selector(|| "settings-search".into())
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .h(px(36.))
                            .mx(space::S1)
                            .px(space::S3)
                            .rounded(radius::POPOVER)
                            .bg(c.background)
                            .border_1()
                            .border_color(c.border)
                            .child(Icon::new(IconName::Search).color(c.icon))
                            .child(div().flex_1().min_w_0().child(self.search.clone())),
                    ),
            )
            .child(div().id("settings-sections").flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.sections_scroll).px(space::S2).pb(space::S4).children(rows))
            .into_any_element()
    }

    /// The timestamp or manual refresh status shown beside the refresh button.
    fn item(&mut self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Some(item) = self.items.get(ix).cloned() else { return div().into_any_element() };
        let body: AnyElement = match item {
            Item::Title(title) => div().debug_selector(|| "settings-title".into()).pt(space::S8).text_ui(TypeSize::Title).medium().text_color(c.text).child(title).into_any_element(),
            Item::Group { label, words } => div()
                .pt(space::S6)
                .pb(space::S2)
                .flex()
                .flex_col()
                .gap(space::S1)
                .when(!label.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(label)))
                .when(!words.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words)))
                .into_any_element(),
            Item::Row { row, first, last } => self.row(*row, first, last, cx),
            Item::Keys { row, first, last } => super::keyboard::line(row, first, last, cx),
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
                .child(kuvo_ui::Notice::said(key, kuvo_ui::Tone::Warning, words))
                .into_any_element(),
            Item::Note { key, words, busy, warning } => div()
                .debug_selector(move || key)
                .pt(space::S4)
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(if warning { c.warning_text } else { c.text_muted })
                .children(busy.then(|| div().pt(px(3.)).child(spinner("settings-reading", IconSize::Nav, c.text_muted))))
                .child(div().flex_1().min_w_0().child(words))
                .into_any_element(),
            Item::Nothing(query) => div().debug_selector(|| "settings-nothing-found".into()).pt(space::S4).text_ui(TypeSize::Body).text_color(c.text_muted).child(format!("No settings match “{query}”.")).into_any_element(),
            Item::Aside { key, icon, title, words } => div()
                .debug_selector(move || key.into())
                .h(px(560.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(space::S3)
                .child(div().flex().items_center().justify_center().size(px(48.)).rounded(radius::PILL).bg(c.sunken).child(Icon::new(icon).size(IconSize::Card).color(c.icon)))
                .child(div().text_center().text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
                .child(div().max_w(px(420.)).text_center().text_ui(TypeSize::Body).text_color(c.text_muted).child(words))
                .into_any_element(),
            Item::Unreached(line) => crate::stale::unreached("settings-unreached", &line, self.fresh_retrying(), cx.listener(|this, _, _, cx| this.try_again(cx)), cx),
            Item::End => div().h(space::S10).into_any_element(),
        };
        div().w_full().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(body)).into_any_element()
    }

    fn row(&mut self, row: Row, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        match row.layout {
            Layout::Bare => return self.bare_row(row, cx),
            Layout::Heading => return self.heading(row, cx),
            Layout::Above => return self.above(row, cx),
            Layout::Alone => return self.alone(row, cx),
            Layout::Beside => {}
        }
        let Row { key, leading, title, detail, tone, why, control, badge, notice, flow, aside, tags, .. } = row;
        // A folded line: its chevron first, pressed whole to open or fold it.
        let (leading, control, folds) = match control {
            Control::Fold { open, act } => (Leading::None, Control::None, Some((open, act))),
            control => (leading, control, None),
        };
        let tile = px(28.);
        // (An item of a kind, as the Vault lists them: its line stays one line, cut in its middle,
        // the whole of it in a tooltip.)
        let one_line = matches!(leading, Leading::Icon(_));
        let line_id = SharedString::from(format!("{key}-line"));
        let (mark, letter) = (format!("{key}-mark"), format!("{key}-initial"));
        let leading: Option<AnyElement> = match leading {
            Leading::None => None,
            Leading::Mark(service) => Some(match kuvo_ui::icon::Mark::of_service(&service) {
                Some(drawn) => div().debug_selector(move || mark).flex().flex_none().items_center().justify_center().size(tile).rounded(radius::PILL).bg(c.sunken).child(drawn.in_tile(tile)).into_any_element(),
                // A service a newer box names, with no mark here: its first letter.
                None => div().debug_selector(move || letter).child(initial(&service, cx)).into_any_element(),
            }),
            Leading::Initial(name) => Some(div().debug_selector(move || letter).child(initial(&name, cx)).into_any_element()),
            // An integration's picture, on its plate as Marketplace draws it; its first letter
            // until it's read, or where there's none.
            Leading::Logo { route, name } => Some(match self.logo(&route, cx) {
                Some(image) => {
                    let id = format!("{key}-logo");
                    div().debug_selector(move || id).flex().flex_none().items_center().justify_center().size(tile).rounded(radius::NAV).bg(c.art.logo_plate).border_1().border_color(c.border).overflow_hidden()
                        .child(gpui::StyledImage::object_fit(gpui::img(image).size(px(18.)), gpui::ObjectFit::Contain)).into_any_element()
                }
                None => div().debug_selector(move || letter).child(initial(&name, cx)).into_any_element(),
            }),
            // What kind of thing it is, in a tile of its own.
            Leading::Icon(icon) => {
                let id = format!("{key}-icon");
                Some(div().debug_selector(move || id).flex().flex_none().items_center().justify_center().size(tile).rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).child(Icon::new(icon).size(IconSize::Nav).color(c.icon)).into_any_element())
            }
            Leading::Face { bot, look } => {
                let id = format!("{key}-face");
                Some(div().debug_selector(move || id).flex().flex_none().items_center().justify_center().size(tile).child(crate::bot_face::bot_face(&bot, &look, px(24.))).into_any_element())
            }
        };
        let leading = match folds.as_ref() {
            Some((open, _)) => Some(Icon::new(if *open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Nav).color(c.icon).into_any_element()),
            None => leading,
        };
        // A card of rows, each its own item: the card's edge drawn a side at a time, a hairline
        // between rows.
        let card = |d: gpui::Stateful<gpui::Div>| {
            d.w_full()
                .bg(c.card)
                .border_color(c.border)
                .border_l_1()
                .border_r_1()
                .when(first, |d| d.rounded_t(radius::POPOVER).border_t_1())
                .when(last, |d| d.rounded_b(radius::POPOVER).border_b_1())
                .px(space::S5)
        };
        if matches!(&control, Control::Field { save: Act::Filter, .. }) {
            let selector = key.clone();
            let control = self.control(&key, control, cx);
            return card(div().id(SharedString::from(key)).debug_selector(move || selector)).child(div().py(space::S3).when(!last, |d| d.border_b_1().border_color(c.border)).child(control)).into_any_element();
        }
        let badge = badge.map(|(words, tone)| badge_of(&key, words, tone, cx));
        // What's wrong with it, inside its row as the one notice (its first line what happened,
        // the rest why).
        let notice = notice.map(|(words, tone)| {
            let tone = if tone == Tone::Warning { kuvo_ui::Tone::Warning } else { kuvo_ui::Tone::Info };
            let (what, why) = words.split_once('\n').map_or((words.clone(), None), |(what, why)| (what.to_owned(), Some(why.to_owned())));
            kuvo_ui::Notice::inline(format!("{key}-notice"), tone, what).detail_opt(why)
        });
        let flow = flow.map(|flow| self.flow(&key, flow, cx));
        // A row that opens a page is pressed whole, its › at the end.
        let opens = match (&control, &folds) {
            (Control::Opens(act), _) => Some(act.clone()),
            (_, Some((_, act))) => Some(act.clone()),
            _ => None,
        };
        let control = match control {
            Control::Opens(_) => Icon::new(IconName::ChevronRight).color(c.icon).into_any_element(),
            control => self.control(&key, control, cx),
        };
        let aside = aside.map(|words| {
            let selector = format!("{key}-aside");
            div().debug_selector(move || selector).flex_none().text_ui(if folds.is_some() { TypeSize::Small } else { TypeSize::Body }).text_color(c.text_muted).child(words)
        });
        // What isn't as usual, quietly, each apart.
        let tags = (!tags.is_empty()).then(|| {
            let selector = format!("{key}-tags");
            div().debug_selector(move || selector).flex_none().flex().items_center().gap(space::S4).text_ui(TypeSize::Small).text_color(c.text_muted).children(tags)
        });
        let selector = key.clone();
        let why_selector = format!("{key}-why");
        let needs_you = format!("{key}-needs-you");
        card(div().id(SharedString::from(key)).debug_selector(move || selector))
            .when_some(opens, |d, act| d.cursor_pointer().hover(|d| d.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .py(if folds.is_some() { space::S3 } else { space::S4 })
                    .when(!last, |d| d.border_b_1().border_color(c.border))
                    .children(leading)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S0_5)
                            .when(!title.is_empty() || badge.is_some(), |d| {
                                d.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(space::S2)
                                        .min_w_0()
                                        .child(div().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                                        .children(badge),
                                )
                            })
                            // A row that needs you (a sign-in that ended): the box's line as the
                            // one notice inside it; else its quiet line.
                            .when(!detail.is_empty(), |d| d.child(if tone == Tone::Warning {
                                kuvo_ui::Notice::inline(needs_you, kuvo_ui::Tone::Warning, detail).into_any_element()
                            } else if one_line {
                                let words = SharedString::from(detail.clone());
                                div().id(line_id.clone()).min_w_0().whitespace_nowrap().overflow_hidden().text_ellipsis_middle().text_ui(TypeSize::Small).text_color(c.text_muted)
                                    .tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(words.clone()).build(cx)).child(detail).into_any_element()
                            } else {
                                div().text_ui(TypeSize::Small).text_color(c.text_muted).child(detail).into_any_element()
                            }))
                            // Why it can't be changed from here, in the box's words: drawn, never hidden.
                            .children(why.map(|why| {
                                div()
                                    .debug_selector(move || why_selector)
                                    .pt(space::S0_5)
                                    .flex()
                                    .items_start()
                                    .gap(space::S1)
                                    .text_ui(TypeSize::Small)
                                    .text_color(c.text_faint)
                                    .child(div().pt(px(2.)).child(Icon::new(IconName::Info).size(IconSize::Nav).color(c.text_faint)))
                                    .child(div().flex_1().min_w_0().child(why))
                            }))
                            .children(notice)
                            .children(flow),
                    )
                    .children(tags)
                    .children(aside)
                    .child(div().flex_none().max_w(px(360.)).child(control)),
            )
            .into_any_element()
    }

    /// A group's own heading: its title, how many beside it, and its Add… at the end.
    fn heading(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Row { key, title, aside, control, .. } = row;
        let control = self.control(&key, control, cx);
        let selector = key.clone();
        div()
            .id(SharedString::from(key.clone()))
            .debug_selector(move || selector)
            .pt(space::S6)
            .pb(space::S2)
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
            .children(aside.map(|count| {
                let selector = format!("{key}-count");
                div().debug_selector(move || selector).text_ui(TypeSize::Small).text_color(c.text_muted).child(count)
            }))
            .child(div().flex_1())
            .child(control)
            .into_any_element()
    }

    /// Over a list's card: its filters on the left, its search on the right.
    fn above(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let Row { key, control, chips, .. } = row;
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

    /// A card of its own: its words, then its buttons under them (a list with nothing in it yet).
    fn alone(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Row { key, detail, control, .. } = row;
        let control = self.control(&key, control, cx);
        let selector = key.clone();
        div()
            .id(SharedString::from(key.clone()))
            .debug_selector(move || selector)
            .w_full()
            .p(space::S6)
            .rounded(radius::POPOVER)
            .border_1()
            .border_color(c.border)
            .bg(c.card)
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(div().max_w(px(560.)).text_ui(TypeSize::Body).text_color(c.text_muted).child(detail))
            .child(control)
            .into_any_element()
    }

    /// Buttons, each as the box styles it; one with a menu opens it (Add…'s kinds), each kind with
    /// its icon and a line above what's set apart.
    fn steps(&mut self, key: &str, steps: Vec<Step>, cx: &mut Context<Self>) -> AnyElement {
        let this = cx.entity().downgrade();
        let buttons: Vec<AnyElement> = steps.into_iter().map(|step| {
            let id = SharedString::from(format!("{key}-{}", step.label.to_lowercase().replace([' ', '…'], "-").trim_end_matches('-')));
            let button = Button::new(id.clone(), step.label);
            let button = match step.style {
                Style::Primary => button.primary(),
                Style::Quiet => button.ghost().quiet(),
                Style::Normal => button,
            };
            if step.picks.is_empty() {
                return match step.act {
                    Some(act) => button.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
                    None => button.disabled(true).into_any_element(),
                };
            }
            let (picks, this) = (step.picks, this.clone());
            PopoverMenu::button(SharedString::from(format!("{id}-popover")), button, move |_, cx| {
                let (picks, this) = (picks.clone(), this.clone());
                cx.new(|cx| {
                    let mut menu = Menu::new(cx).width(px(280.));
                    for pick in picks {
                        if pick.divider {
                            menu = menu.separator();
                        }
                        let mut entry = MenuEntry::new(pick.label);
                        if let Some(icon) = pick.icon {
                            entry = entry.icon(icon);
                        }
                        let this = this.clone();
                        entry = match pick.act {
                            Some(act) => entry.on_select(move |_, cx| {
                                this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                            }),
                            None => entry.disabled(true),
                        };
                        menu = menu.entry(entry);
                    }
                    menu
                })
            })
            .align_right()
            .into_any_element()
        }).collect();
        div().flex().items_center().gap(space::S2).children(buttons).into_any_element()
    }

    /// A row on the page itself: a group's one multi-line field, full width; or a whole by its
    /// parts, its title and actions over its bar.
    fn bare_row(&mut self, row: Row, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let Row { key, title, detail, tone, why, control, .. } = row;
        let selector = key.clone();
        let why = why.map(|why| div().debug_selector({ let key = key.clone(); move || format!("{key}-why") }).pt(space::S2).text_ui(TypeSize::Small).text_color(c.text_faint).child(why));
        let body: AnyElement = match control {
            Control::Parts { parts, actions, busy, open, expand } => {
                let buttons = self.buttons(&key, actions, cx);
                let header = div()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5).child(div().debug_selector({ let key = key.clone(); move || format!("{key}-title") }).text_ui(TypeSize::Body).medium().text_color(c.text).child(title)).when(!detail.is_empty(), |d| d.child(if tone == Tone::Warning { kuvo_ui::Notice::inline(format!("{key}-needs-you"), kuvo_ui::Tone::Warning, detail).into_any_element() } else { div().text_ui(TypeSize::Small).text_color(c.text_muted).child(detail).into_any_element() })))
                    .children(busy.map(|words| div().debug_selector({ let key = key.clone(); move || format!("{key}-busy") }).flex().items_center().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted).child(spinner(SharedString::from(format!("{key}-busy-spinner")), IconSize::Nav, c.text_muted)).child(div().id(SharedString::from(format!("{key}-busy-label"))).child(words).pulsing())))
                    .children(buttons);
                div().flex().flex_col().gap(space::S3).child(header).child(parts_drawn(&key, &parts, open, expand, cx)).into_any_element()
            }
            control => {
                let field = self.field(&key).cloned();
                let busy = match &control {
                    Control::Field { busy, .. } => busy.clone(),
                    _ => None,
                };
                let lines = match &control {
                    Control::Field { lines, .. } => *lines,
                    _ => None,
                };
                let search = matches!(&control, Control::Field { save: Act::Filter, .. });
                match field {
                    Some(field) => div()
                        .debug_selector({ let key = key.clone(); move || format!("{key}-field") })
                        .when(search, |d| d.flex().items_center().gap(space::S2).child(Icon::new(IconName::Search).size(IconSize::Nav).color(c.text_faint)))
                        .on_mouse_down_out({
                            let leave = field.focus_handle(cx);
                            move |_, window, cx| if leave.is_focused(window) { window.blur(cx) }
                        })
                        .relative()
                        .w_full()
                        .min_h(px(lines.map_or(if search { 36. } else { 32. }, |(min, _)| min as f32 * 22. + 24.)))
                        .px(if search { space::S3 } else { space::S4 })
                        .py(if search { space::S2 } else { space::S3 })
                        .rounded(if search { radius::NAV } else { radius::POPOVER })
                        .border_1()
                        .border_color(c.border_strong)
                        .bg(c.card)
                        .child(div().flex_1().min_w_0().child(field))
                        .children(busy.map(|_| div().absolute().top(space::S3).right(space::S3).child(spinner(SharedString::from(format!("{key}-busy")), IconSize::Nav, c.text_muted))))
                        .into_any_element(),
                    None => self.control(&key, control, cx),
                }
            }
        };
        div().id(SharedString::from(key)).debug_selector(move || selector).w_full().child(body).children(why).into_any_element()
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
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(30.))
                            .px(space::S3)
                            .flex()
                            .items_center()
                            .rounded(radius::NAV)
                            .border_1()
                            .border_color(c.border_strong)
                            .bg(c.card)
                            .child(div().flex_1().min_w_0().child(field)),
                    )
                    .child(Button::new(go, title).size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))))
            }))
            .when(!buttons.is_empty(), |d| d.child(div().flex().flex_wrap().gap(space::S2).children(buttons)))
            .into_any_element()
    }

    fn buttons(&mut self, key: &str, buttons: Vec<Push>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        buttons
            .into_iter()
            .map(|push| {
                let id = SharedString::from(format!("{key}-{}", push.label.to_lowercase().replace([' ', '…'], "-").trim_end_matches('-')));
                // (One that takes something away is drawn as the rest: what asks first is the
                // confirm, whose button is the destructive one.)
                // (A Copy just used says so, with a check, for two seconds; its id stays.)
                let copied = matches!(&push.act, Some(Act::Copy(text)) if self.copied.as_ref().is_some_and(|(copied, _)| copied == text));
                let button = if copied { Button::new(id, "Copied").icon(IconName::Check) } else { Button::new(id, push.label) }.size(ButtonSize::Small);
                match push.act {
                    Some(act) => button.on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
                    None => button.disabled(true).into_any_element(),
                }
            })
            .collect()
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
            Control::Model { shown, current, unset, path, was, levels } => {
                let (this, kept) = (cx.entity().downgrade(), cx.entity().downgrade());
                let client = self.client.clone();
                crate::model_picker::setting_button(
                    key,
                    shown,
                    move |window, cx| {
                        // (What the box last said, read as it opens rather than copied as it's drawn.)
                        let offered = this
                            .upgrade()
                            .and_then(|view| match &view.read(cx).offered {
                                Reading::Ready(offered) => Some(offered.clone()),
                                _ => None,
                            })
                            .unwrap_or_default();
                        let catalog = crate::model_picker::Catalog::new(&offered, |_| true).with_unset(unset.clone(), "", current.is_none());
                        let (this, kept, client, current, starred, was) = (this.clone(), kept.clone(), client.clone(), current.clone(), offered.starred.clone(), was.clone());
                        let levels = levels.clone();
                        let leveled = this.clone();
                        cx.new(|cx| {
                            let picker = crate::model_picker::ModelPicker::new(
                                std::sync::Arc::new(catalog),
                                starred,
                                current,
                                client,
                                std::rc::Rc::new(move |picked: Option<kuvo_box::typed::ModelRef>, _, cx| {
                                    let model = picked.map(|picked| format!("{}/{}", picked.provider_id, picked.id));
                                    if model != was {
                                        this.update(cx, |this, cx| this.act(Act::SetModel { path, model, was: was.clone() }, cx)).ok();
                                    }
                                }),
                                window,
                                cx,
                            )
                            .refresh_when_opened(Some(offered), crate::model_picker::RefreshModels::Defaults, window, cx);
                            // The box's levels for this one (the model for new sessions'), picked
                            // as New Sessions' Thinking.
                            let picker = match levels {
                                Some(Levels { choices, held, at }) => picker.levels(choices, held, std::rc::Rc::new(move |picked: Option<String>, _, cx| {
                                    let Some(picked) = picked else { return };
                                    leveled.update(cx, |this, cx| this.act(Act::Change { at: at.clone(), value: serde_json::json!(picked), asked: false }, cx)).ok();
                                })),
                                None => picker,
                            };
                            picker.on_starred(std::rc::Rc::new(move |starred, cx| {
                                kept.update(cx, |this, _| {
                                    if let Reading::Ready(offered) = &mut this.offered {
                                        offered.starred = Some(starred);
                                    }
                                })
                                .ok();
                            }))
                        })
                    },
                    cx,
                )
            }
            Control::Buttons(buttons) => div().flex().gap(space::S2).children(self.buttons(key, buttons, cx)).into_any_element(),
            Control::Field { more, lines, unit, save, browse, picks, busy, .. } => {
                let field = self.field(key).cloned();
                let leave = field.as_ref().map(|field| field.focus_handle(cx));
                let selector = format!("{key}-field");
                let search = matches!(save, Act::Filter);
                let stacked = lines.is_some();
                // In the field, at its end: a change on its way, common values to pick, a folder to
                // choose.
                let busy = busy.map(|_| spinner(SharedString::from(format!("{key}-busy")), IconSize::Nav, c.text_muted).into_any_element());
                let picks = (!picks.is_empty()).then(|| {
                    let choices = picks.into_iter().map(|push| (push.label, None, push.act, false)).collect();
                    self.picks_menu(&format!("{key}-picks"), choices, cx)
                });
                let browse = browse.map(|act| {
                    Button::icon_only(SharedString::from(format!("{key}-browse")), IconName::Folder, "Choose a Folder…").ghost().size(ButtonSize::Small).tooltip("Choose a Folder…").on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element()
                });
                let input = div()
                    .debug_selector(move || selector)
                    // A press anywhere else leaves it (it's saved then), as on any page.
                    .when_some(leave, |d, leave| d.on_mouse_down_out(move |_, window, cx| if leave.is_focused(window) { window.blur(cx) }))
                    .when(search, |d| d.w_full())
                    .when(!search, |d| d.w(px(if stacked || browse.is_some() { 320. } else if unit.is_some() { 150. } else { 260. })))
                    .min_h(px(lines.map_or(32., |(min, _)| min as f32 * 22. + 12.)))
                    .pl(space::S3)
                    .pr(if browse.is_some() || picks.is_some() { space::S1 } else { space::S3 })
                    .flex()
                    .when(stacked, |d| d.py(space::S2).items_start())
                    .when(!stacked, |d| d.items_center())
                    .gap(space::S2)
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.card)
                    .children(search.then(|| Icon::new(IconName::Search).size(IconSize::Nav).color(c.text_faint)))
                    .children(field.map(|field| div().flex_1().min_w_0().child(field)))
                    .children(unit.map(|unit| div().flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(unit)))
                    .children(busy)
                    .children(picks)
                    .children(browse);
                div().flex().items_center().when(search, |d| d.w_full()).gap(space::S2).child(input).children(self.buttons(key, more, cx)).into_any_element()
            }
            Control::Segments(choices) => {
                let this = cx.entity().downgrade();
                div()
                    .debug_selector({ let key = key.to_owned(); move || format!("{key}-segments") })
                    .flex()
                    .items_center()
                    .gap(space::S0_5)
                    .p(px(2.))
                    .rounded(radius::NAV)
                    .bg(c.element)
                    .children(choices.into_iter().enumerate().map(|(ix, (label, act, chosen))| {
                        let selector = format!("{key}-segment-{ix}");
                        let this = this.clone();
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .px(space::S3)
                            .h(px(26.))
                            .flex()
                            .items_center()
                            .rounded(radius::SMALL)
                            .text_ui(TypeSize::Small)
                            .when(chosen, |d| d.bg(c.element_raised).text_color(c.text).medium().shadow(cx.theme().card_shadow()))
                            .when(!chosen, |d| d.text_color(c.text_muted))
                            .when(!chosen && act.is_some(), |d| d.cursor_pointer().hover(|d| d.text_color(c.text)))
                            .child(label)
                            .when_some(act.filter(|_| !chosen), |d, act| {
                                d.on_click(move |_, _, cx| {
                                    this.update(cx, |this, cx| this.act(act.clone(), cx)).ok();
                                })
                            })
                    }))
                    .into_any_element()
            }
            Control::Parts { parts, open, expand, .. } => parts_drawn(key, &parts, open, expand, cx),
            Control::Steps(steps) => self.steps(key, steps, cx),
            Control::Fold { .. } => div().into_any_element(),
            Control::Opens(act) => Button::icon_only(SharedString::from(format!("{key}-open")), IconName::ChevronRight, "Open").ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx))).into_any_element(),
            Control::Menu { shown, choices } => {
                let this = cx.entity().downgrade();
                let id = SharedString::from(format!("{key}-menu"));
                // (Every choice off, its computer offline: drawn off, and it doesn't open.)
                let off = shown.is_some() && !choices.is_empty() && choices.iter().all(|(_, _, _, act, _)| act.is_none());
                // A menu of actions shows "…"; a setting's shows what's chosen (a dash for none).
                let trigger: AnyElement = match shown {
                    None => Button::icon_only(id.clone(), IconName::More, "More").ghost().size(ButtonSize::Small).into_any_element(),
                    Some(shown) => div()
                        .id(id.clone())
                        .debug_selector({
                            let id = id.to_string();
                            move || id
                        })
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .min_w(px(160.))
                        .h(px(32.))
                        .px(space::S3)
                        .rounded(radius::NAV)
                        .border_1()
                        .border_color(c.border_strong)
                        .bg(c.card)
                        .when(!off, |d| d.cursor_pointer())
                        // (Off: its frame and chevrons quiet, its value as it is.)
                        .when(off, |d| d.border_color(c.border).bg(gpui::transparent_black()))
                        .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Body).text_color(c.text).child(if shown.is_empty() { "—".to_owned() } else { shown }))
                        .child(div().flex().flex_none().flex_col().child(Icon::new(IconName::ChevronUp).size(IconSize::Indicator).color(if off { c.text_faint } else { c.icon })).child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(if off { c.text_faint } else { c.icon })))
                        .into_any_element(),
                };
                if off {
                    return trigger;
                }
                let wide = choices.iter().any(|(_, line, ..)| line.is_some());
                PopoverMenu::new(SharedString::from(format!("{key}-popover")), trigger, move |_, cx| {
                    let (choices, this) = (choices.clone(), this.clone());
                    cx.new(|cx| {
                        let mut menu = Menu::new(cx).width(px(if wide { 420. } else { 240. })).check_at_end();
                        for (label, line, mark, act, checked) in choices {
                            let this = this.clone();
                            let mut entry = MenuEntry::new(label).checked(checked);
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
                                entry = entry.detail(line);
                            }
                            menu = menu.entry(entry);
                        }
                        menu
                    })
                })
                .align_right()
                .into_any_element()
            }
            Control::Themes { shown, choices } => {
                let this = cx.entity().downgrade();
                let id = SharedString::from(format!("{key}-menu"));
                let picked = choices.iter().find(|(_, _, picked, _)| *picked).map(|(id, ..)| *id);
                let trigger = div()
                    .id(id.clone())
                    .debug_selector({
                        let id = id.to_string();
                        move || id
                    })
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .min_w(px(200.))
                    .h(px(32.))
                    .px(space::S3)
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.card)
                    .cursor_pointer()
                    .children(picked.map(|id| kuvo_ui::menu::swatch_drawn(swatch(id))))
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Body).text_color(c.text).child(shown))
                    .child(div().flex().flex_none().flex_col().child(Icon::new(IconName::ChevronUp).size(IconSize::Indicator).color(c.icon)).child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.icon)));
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
            Control::Windows(meters) => windows(key, &meters, self.now.unwrap_or_else(time::now_ms), cx),
            Control::Thing { buttons, menu, switch, busy } => {
                let menu = (!menu.is_empty()).then(|| self.control(key, Control::Menu { shown: None, choices: menu.into_iter().map(|push| (push.label, None, None, push.act, false)).collect() }, cx));
                let switch = switch.map(|(on, act)| self.control(key, Control::Switch { on, act }, cx));
                let busy = busy.map(|words| self.control(key, Control::Busy(words), cx));
                div().flex().items_center().gap(space::S2).children(busy).children(self.buttons(key, buttons, cx)).children(menu).children(switch).into_any_element()
            }
        }
    }
}

impl SettingsView {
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

/// The colours a whole's parts are drawn in, in order: the last a neutral grey, for what's left.
fn part_color(ix: usize, count: usize, cx: &App) -> Hsla {
    let c = &cx.theme().colors;
    if ix + 1 == count && count > 1 {
        return c.text_faint;
    }
    c.art.parts[ix % c.art.parts.len()]
}

/// A whole by its parts: one bar of them, each its colour and share; under it each one's dot,
/// name and words; and, where they're made of more, a breakdown that opens.
fn parts_drawn(key: &str, parts: &[Part], open: bool, expand: Act, cx: &mut Context<SettingsView>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let count = parts.len();
    // (A part too small to see still shows a sliver.)
    let bar = div()
        .debug_selector({ let key = key.to_owned(); move || format!("{key}-bar") })
        .h(px(10.))
        .w_full()
        .flex()
        .gap(px(2.))
        .rounded(radius::PILL)
        .overflow_hidden()
        .bg(c.border)
        .children(parts.iter().enumerate().filter(|(_, part)| part.share > 0.).map(|(ix, part)| div().h_full().flex_basis(gpui::relative(part.share.max(0.004))).min_w(px(3.)).bg(part_color(ix, count, cx))));
    let legend = div().flex().flex_wrap().gap_x(space::S6).gap_y(space::S2).children(parts.iter().enumerate().map(|(ix, part)| {
        let selector = format!("{key}-part-{ix}");
        div()
            .debug_selector(move || selector)
            .flex()
            .flex_col()
            .gap(space::S0_5)
            .child(div().flex().items_center().gap(space::S1_5).text_ui(TypeSize::Small).text_color(c.text_muted).child(div().size(px(8.)).rounded(radius::PILL).bg(part_color(ix, count, cx))).child(part.title.clone()))
            .child(div().pl(px(14.)).text_ui(TypeSize::Small).text_color(c.text).child(part.words.clone()))
    }));
    let made_of: Vec<&Part> = parts.iter().filter(|part| !part.parts.is_empty()).collect();
    let breakdown = (!made_of.is_empty()).then(|| {
        let toggle = div()
            .id(SharedString::from(format!("{key}-breakdown")))
            .debug_selector({ let key = key.to_owned(); move || format!("{key}-breakdown") })
            .flex()
            .items_center()
            .gap(space::S1)
            .cursor_pointer()
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted)
            .hover(|d| d.text_color(c.text))
            .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Nav).color(c.icon))
            .child("Breakdown")
            .on_click(cx.listener(move |this, _, _, cx| this.act(expand.clone(), cx)));
        let list = open.then(|| {
            div()
                .debug_selector({ let key = key.to_owned(); move || format!("{key}-breakdown-list") })
                .mt(space::S1)
                .flex()
                .flex_col()
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(c.border)
                .bg(c.card)
                .px(space::S5)
                .children(made_of.iter().flat_map(|part| {
                    let heading = div().pt(space::S3).pb(space::S1).text_ui(TypeSize::Small).medium().text_color(c.text).child(part.title.clone()).into_any_element();
                    std::iter::once(heading).chain(part.parts.iter().map(|(title, words)| {
                        div().flex().items_center().justify_between().gap(space::S3).py(space::S1).text_ui(TypeSize::Small).child(div().min_w_0().truncate().text_color(c.text_muted).child(title.clone())).child(div().flex_none().text_color(c.text).child(words.clone())).into_any_element()
                    }))
                }))
                .child(div().h(space::S3))
        });
        div().flex().flex_col().child(toggle).children(list)
    });
    div().flex().flex_col().gap(space::S3).child(bar).child(legend).children(breakdown).into_any_element()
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

fn initial(name: &str, cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let letter = name.chars().next().map(|first| first.to_uppercase().to_string()).unwrap_or_default();
    div().flex().flex_none().items_center().justify_center().size(px(28.)).rounded(radius::PILL).bg(c.sunken).text_ui(TypeSize::Small).medium().text_color(c.text_muted).child(letter).into_any_element()
}

/// Windows of use, as the rail's hover card shows them: each one's name, share and meter, and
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
            // Its colour is the box's level, as the rail's rings.
            let color = crate::rail::level_color(meter.level, cx);
            let words = crate::rail::level_words_color(meter.level, cx);
            let calm = matches!(meter.level, Level::Calm | Level::Unknown);
            let resets = meter.resets_at.map(|at| format!("Resets in {}", time::until(at, now)));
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
                .child(div().h(px(4.)).w_full().rounded(radius::PILL).bg(c.border).child(div().h_full().w(gpui::relative(meter.share)).rounded(radius::PILL).bg(color)))
                .children(resets.map(|resets| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(resets)))
        }))
        .into_any_element()
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if let Some(account) = self.account_page().cloned() {
            return div().id("settings-page").debug_selector(|| "settings-account".into()).size_full().bg(c.sidebar).child(account);
        }
        // The window's own box held for its update: its settings wait under the window's notice.
        if self.side() == Side::Computer && self.computer_key().is_none() && self.home.gate().is_held() {
            return div().id("settings-page").debug_selector(|| "settings-held".into()).size_full().bg(c.sidebar);
        }
        if std::mem::take(&mut self.focus_confirm) && (self.confirm.is_some() || self.folder_picker.is_some() || self.why_skipped) {
            window.focus(&self.confirm_focus, cx);
        }
        if self.theme != cx.theme().id {
            self.rebuild(cx);
        }
        self.hear_blurs(window, cx);
        let loading = self.items.iter().all(|item| matches!(item, Item::Title(_) | Item::End | Item::Note { busy: true, .. }))
            .then(|| self.items.iter().find_map(|item| match item { Item::Note { words, busy: true, .. } => Some(words.clone()), _ => None })).flatten();
        let head = self.head.clone().map(|head| {
            let computer = self.computer_key().map(str::to_owned);
            div().flex_none().flex().justify_center().px(space::S8).child(div().w_full().max_w(px(PAGE_WIDTH)).child(computer_head(head, computer, cx)))
        });
        let page = match loading {
            Some(words) => div().size_full().flex().items_center().justify_center().child(kuvo_ui::small::LoadingLabel::new("page-loading", words)).into_any_element(),
            None => list(self.list.clone(), cx.processor(move |this, ix, _, cx| this.item(ix, cx))).size_full().into_any_element(),
        };
        let problem = self.problem.clone().map(|problem| {
            // Over the page, which starts under it: never over its title.
            div()
                .flex_none()
                .pt(space::S4)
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
            let card = confirm_card(
                ConfirmIds { card: "settings-confirm", cancel: "confirm-cancel", go: "confirm-go", calm: confirm.calm },
                &self.confirm_focus,
                (confirm.title, confirm.body, confirm.button),
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| {
                    this.confirm = None;
                    cx.notify();
                }),
                cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.confirm = None;
                        cx.notify();
                    }
                }),
                cx.listener(|this, _: &gpui::ClickEvent, _, cx| this.confirmed(cx)),
                cx,
            );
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
            let body: AnyElement = if let Some(problem) = picker.problem {
                kuvo_ui::Notice::said("folder-picker-problem", kuvo_ui::Tone::Error, problem).into_any_element()
            } else if let Some(folder) = &picker.folder {
                if folder.folders.is_empty() {
                    div().px(space::S1).py(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child("No folders in here.").into_any_element()
                } else {
                    let count = folder.folders.len();
                    let rows: Vec<_> = folder
                        .folders
                        .iter()
                        .enumerate()
                        .map(|(ix, named)| {
                            let path = named.path.clone();
                            let last = ix + 1 == count;
                            let selector = format!("settings-folder-{ix}");
                            div()
                                .id(("settings-folder", ix))
                                .debug_selector(move || selector)
                                .flex()
                                .items_center()
                                .gap(space::S3)
                                .px(space::S4)
                                .py(space::S2)
                                .when(!last, |d| d.border_b_1().border_color(c.border))
                                .hover(|s| s.bg(c.hover))
                                .cursor_pointer()
                                .child(Icon::new(if named.repository { IconName::Branch } else { IconName::Folder }).size(IconSize::Nav).color(c.icon))
                                .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(named.name.clone()))
                                .child(Icon::new(IconName::ChevronRight).size(IconSize::Nav).color(c.text_faint))
                                .on_click(cx.listener(move |this, _, _, cx| this.browse_folder(path.clone(), cx)))
                                .into_any_element()
                        })
                        .collect();
                    div()
                        .rounded(radius::NAV)
                        .border_1()
                        .border_color(c.border)
                        .bg(c.card)
                        .overflow_hidden()
                        .child(div().id("settings-folder-list").max_h(px(280.)).overflow_y_scroll().flex().flex_col().children(rows))
                        .into_any_element()
                }
            } else {
                kuvo_ui::small::LoadingLabel::new("settings-folder-reading", "Reading this folder…").compact().into_any_element()
            };
            let ready = picker.folder.is_some();
            // New Folder…: where the computer makes one by its name, once the folder's read.
            let offers_new = ready && !unread && self.client.as_ref().is_some_and(kuvo_box::BoxClient::makes_folders);
            let new_folder = self.new_folder.as_mut().filter(|_| offers_new).map(|new| {
                if std::mem::take(&mut new.focus) {
                    window.focus(&new.field.focus_handle(cx), cx);
                }
                let blank = new.field.read(cx).text().trim().is_empty();
                div()
                    .debug_selector(|| "settings-new-folder".into())
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                            .child(div().flex_1().min_w_0().debug_selector(|| "settings-new-folder-name".into()).child(new.field.clone()))
                            .child(Button::new("settings-new-folder-cancel", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                                this.new_folder = None;
                                cx.notify();
                            })))
                            .child(
                                Button::new("settings-new-folder-make", if new.making { "Making…" } else { "Make Folder" })
                                    .primary()
                                    .size(ButtonSize::Small)
                                    .disabled(blank || new.making)
                                    .on_click(cx.listener(|this, _, _, cx| this.make_new_folder(cx))),
                            ),
                    )
                    .when_some(new.problem.clone(), |d, problem| {
                        d.child(div().debug_selector(|| "settings-new-folder-problem".into()).pl(px(22.)).text_ui(TypeSize::Small).text_color(c.danger).child(problem))
                    })
                    .into_any_element()
            });
            let new_button = (offers_new && new_folder.is_none()).then(|| {
                Button::new("settings-folder-new", "New Folder…").ghost().on_click(cx.listener(|this, _, _, cx| this.open_new_folder(cx)))
            });
            let at = picker.at;
            let for_form = picker.for_form.clone();
            let path = picker.path.clone();
            let card = div()
                .id("settings-folder-picker")
                .debug_selector(|| "settings-folder-picker".into())
                .track_focus(&self.confirm_focus)
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.new_folder = None;
                        this.folder_picker = None;
                        cx.notify();
                    }
                }))
                .w(px(480.))
                .p(space::S6)
                .flex()
                .flex_col()
                .gap(space::S3)
                .rounded(radius::CARD)
                .bg(c.elevated)
                .border_1()
                .border_color(c.border)
                .shadow(cx.theme().elevated_shadow())
                .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(picker.words.choose))
                .when(!picker.words.message.is_empty(), |d| d.child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(picker.words.message)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .child(up_button)
                        .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                        .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(picker.path)),
                )
                .children(new_folder)
                .child(body)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::S2)
                        .pt(space::S2)
                        .children(new_button)
                        .child(div().flex_1())
                        .child(Button::new("settings-folder-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                            this.folder_picker = None;
                            cx.notify();
                        })))
                        .child(Button::new("settings-folder-choose", picker.words.prompt).primary().disabled(!ready).on_click(cx.listener(move |this, _, _, cx| {
                            this.folder_picker = None;
                            match (&for_form, this.form().cloned()) {
                                (Some(field), Some(form)) => form.update(cx, |form, cx| form.chose_folder(field, &path, cx)),
                                // (Its form closed meanwhile: nothing to put it in.)
                                (Some(_), None) => {}
                                (None, _) => this.act(Act::Change { at: at.clone(), value: serde_json::json!(path), asked: false }, cx),
                            }
                            cx.notify();
                        }))),
                )
                .into_any_element();
            sheet_keyed(card, "settings-folder-picker", crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.folder_picker = None;
                cx.notify();
            }), cx)
        });
        let rename = self.rename_account.as_mut().map(|rename| {
            if std::mem::take(&mut rename.focus) {
                window.focus(&rename.field.focus_handle(cx), cx);
            }
            let blank = rename.field.read(cx).text().trim().is_empty();
            let card = div()
                .debug_selector(|| "account-rename".into())
                .w(px(400.)).max_w_full()
                .flex().flex_col().gap(space::S4).p(space::S5)
                .rounded(radius::NAV).bg(c.card).border_1().border_color(c.border)
                .shadow(cx.theme().elevated_shadow())
                .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(format!("Rename {}", rename.name)))
                .child(div().debug_selector(|| "account-rename-field".into()).child(rename.field.clone()))
                .child(div().flex().justify_end().gap(space::S2)
                    .child(Button::new("account-rename-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| {
                        this.rename_account = None;
                        cx.notify();
                    })))
                    .child(Button::new("account-rename-save", "Save").primary().disabled(blank)
                        .on_click(cx.listener(|this, _, _, cx| this.save_account_name(cx)))))
                .into_any_element();
            sheet_keyed(card, "account-rename", crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.rename_account = None;
                cx.notify();
            }), cx)
        });
        let sign_in = self.sign_in.clone().map(|sheet_view| {
            let close = sheet_view.clone();
            sheet_keyed(sheet_view.clone().into_any_element(), ("sign-in", sheet_view.entity_id().as_u64()), move |_, cx| close.update(cx, |this, cx| this.close(cx)), cx)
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
                    .when(ix > 0, |d| d.border_t_1().border_color(c.border))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(name))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(skipped.why.clone()))
            });
            let count = said.skipped.len();
            let card = div()
                .id("settings-why-skipped")
                .debug_selector(|| "settings-why-skipped".into())
                .track_focus(&self.confirm_focus)
                .on_key_down(cx.listener(move |this, event: &gpui::KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        close(this, cx);
                    }
                }))
                .w(px(480.))
                .max_w_full()
                .p(space::S6)
                .flex()
                .flex_col()
                .gap(space::S3)
                .rounded(radius::CARD)
                .bg(c.elevated)
                .border_1()
                .border_color(c.border)
                .shadow(cx.theme().elevated_shadow())
                .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(if count == 1 { "1 Sign-in Stayed in the Keychain".to_owned() } else { format!("{count} Sign-ins Stayed in the Keychain") }))
                .child(div().id("settings-why-skipped-list").max_h(px(320.)).overflow_y_scroll().flex().flex_col().children(rows))
                .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Nothing was taken out of the Keychain for these. Add them by hand if you need them."))
                .child(div().flex().justify_end().pt(space::S2).child(Button::new("settings-why-skipped-done", "Done").primary().on_click(cx.listener(move |this, _, _, cx| close(this, cx)))))
                .into_any_element();
            sheet_keyed(card, "settings-why-skipped", crate::overlay::closing(cx, move |this: &mut Self, _, cx| close(this, cx)), cx)
        });
        div()
            .id("settings-page")
            .debug_selector(|| "settings-page".into())
            .relative()
            .size_full()
            // (A section drawn alone sits on the page of the area it's in.)
            .bg(if self.only.is_some() { c.surface } else { c.sidebar })
            .child(div().size_full().flex().flex_col().children(problem).children(head).child(div().flex_1().min_h_0().child(page)))
            .children(confirm)
            .children(rename)
            .children(sign_in)
            .children(form)
            .children(vault_sheet)
            .children(folder_picker)
            .children(why_skipped)
    }
}

/// The debug selectors of a confirm's card and its two buttons.
pub(crate) struct ConfirmIds {
    pub card: &'static str,
    pub cancel: &'static str,
    pub go: &'static str,
    /// What goes ahead destroys nothing: its button is the primary one, not red.
    pub calm: bool,
}

/// A confirm as a box words it (its question, what it comes to, the button that goes ahead), drawn
/// alike wherever one is asked: Cancel, Escape, and the destructive button.
pub(crate) fn confirm_card(
    ids: ConfirmIds,
    focus: &gpui::FocusHandle,
    words: (String, String, String),
    cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    escape: impl Fn(&gpui::KeyDownEvent, &mut Window, &mut App) + 'static,
    go: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    confirm_card_with(ids, focus, words, None, cancel, escape, go, cx)
}

/// A confirm (as [`confirm_card`]) with a choice of its own between what it comes to and its
/// buttons (a checkbox the box offers, say).
#[allow(clippy::too_many_arguments)]
pub(crate) fn confirm_card_with(
    ids: ConfirmIds,
    focus: &gpui::FocusHandle,
    (title, message, label): (String, String, String),
    choice: Option<AnyElement>,
    cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    escape: impl Fn(&gpui::KeyDownEvent, &mut Window, &mut App) + 'static,
    go: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let message = div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(message).into_any_element();
    confirm_card_parts(ids, focus, (title, message, label), choice, cancel, escape, go, cx)
}

/// A confirm (as [`confirm_card_with`]) whose words under its question are drawn by the asker (a
/// folder on a line of its own, say).
#[allow(clippy::too_many_arguments)]
pub(crate) fn confirm_card_parts(
    ids: ConfirmIds,
    focus: &gpui::FocusHandle,
    (title, message, label): (String, AnyElement, String),
    choice: Option<AnyElement>,
    cancel: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    escape: impl Fn(&gpui::KeyDownEvent, &mut Window, &mut App) + 'static,
    go: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let c = &cx.theme().colors;
    let card = ids.card;
    div()
        .id(card)
        .debug_selector(move || card.into())
        .track_focus(focus)
        .on_key_down(escape)
        .w(px(400.))
        .flex()
        .flex_col()
        .gap(space::S3)
        .p(space::S6)
        .rounded(radius::CARD)
        .bg(c.elevated)
        .border_1()
        .border_color(c.border)
        .shadow(cx.theme().elevated_shadow())
        .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
        .child(message)
        .children(choice)
        .child(div().flex().justify_end().gap(space::S2).pt(space::S2).child(Button::new(ids.cancel, "Cancel").on_click(cancel)).child({
            let go_button = Button::new(ids.go, label);
            if ids.calm { go_button.primary() } else { go_button.destructive() }
        }.on_click(go)))
        .into_any_element()
}

/// A sheet over the window, on a dimmed backdrop that takes the clicks.
pub(crate) fn sheet(content: AnyElement, dismiss: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    sheet_keyed(content, "sheet-content", dismiss, cx)
}

fn sheet_keyed(content: AnyElement, id: impl Into<gpui::ElementId>, dismiss: impl Fn(&mut Window, &mut App) + 'static, cx: &App) -> AnyElement {
    let card = div().id((id.into(), "settings-sheet-content")).debug_selector(|| "settings-sheet-content".into()).occlude().child(content).animate_in(Direction::FromTop, true);
    crate::overlay::sheet("settings-sheet", card, dismiss, cx)
}

/// A computer's page head: its name and what it is, then its tabs along the top.
fn computer_head(head: super::Head, computer: Option<String>, cx: &mut Context<SettingsView>) -> AnyElement {
    let c = cx.theme().colors.clone();
    let super::Head { name, kind, tabs, open, line } = head;
    // (Under its name: the quiet line while it isn't answering, #994.)
    let line = line.map(|(line, retrying)| crate::stale::bar("settings-stale", &line, retrying, cx.listener(|this, _, _, cx| this.try_again(cx)), cx));
    let tabs = tabs.into_iter().map(|(id, title)| {
        let chosen = id == open;
        let selector = format!("settings-tab-{id}");
        let place = box_key(computer.as_deref().unwrap_or_default(), &id);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .px(space::S2)
            .pb(space::S2)
            .mb(px(-1.))
            .cursor_pointer()
            .text_ui(TypeSize::Small)
            .border_b_2()
            .when(chosen, |d| d.border_color(c.text).text_color(c.text).medium())
            .when(!chosen, |d| d.border_color(gpui::transparent_black()).text_color(c.text_muted).hover(|d| d.text_color(c.text)))
            .child(title)
            .on_click(cx.listener(move |_, _, _, cx| cx.emit(Pick { place: place.clone(), record: true })))
    });
    div()
        .debug_selector(|| "settings-title".into())
        .pt(space::S8)
        .flex()
        .flex_col()
        .gap(space::S4)
        .child(
            div().flex().items_baseline().gap(space::S2)
                .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child(name))
                .when(!kind.is_empty(), |d| d.child(div().debug_selector(|| "settings-computer-kind".into()).text_ui(TypeSize::Body).text_color(c.text_faint).child(format!("· {kind}")))),
        )
        .children(line)
        .child(div().debug_selector(|| "settings-tabs".into()).flex().flex_wrap().gap(space::S1).border_b_1().border_color(c.border).children(tabs))
        .into_any_element()
}

/// A theme's picture in the theme menus: its own surface, edge and accent.
fn swatch(id: &str) -> kuvo_ui::menu::Swatch {
    let theme = kuvo_ui::Theme::named(id, kuvo_ui::Appearance::Light);
    let c = &theme.colors;
    kuvo_ui::menu::Swatch { fill: c.surface, edge: c.border_strong, dot: c.accent }
}
