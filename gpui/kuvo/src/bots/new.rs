//! New Bot, drawn: one centred column, face first (the bot as it will be, its colours and shapes
//! under it), its name and what it should help with, one row of pickers each with its default
//! (model, personality, computer), Create Bot, and the box's suggestions as cards below. A bot
//! always gets a folder of its own: where it works is changed later, not chosen here.
//! Everything offered is the box's (`kuvo/bots/templates`, the models offered, Runs on).

use gpui::{
    AnyElement, App, Context, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement, Styled, div,
    prelude::FluentBuilder as _, px,
};
use kuvo_box::areas::Look;
use kuvo_box::bots::{Template, Templates};
use kuvo_ui::{
    ActiveTheme, AnswerKind, AnswerLine, Divider, Icon, IconName, IconSize, ListHeader, StyledType, TypeSize,
    button::{Button, ButtonSize},
    menu::{PopoverMenu, Tooltip},
    theme::{radius, space},
};

use super::{Act, BotsView, Reading};
use super::page::profile_face;

/// How wide the form is, and the suggestions under it, at most.
const FORM_WIDTH: f32 = 540.;
const SUGGESTIONS_WIDTH: f32 = 820.;
const FACE_SIZE: f32 = 84.;
/// Chief's face beside the field a bot is described in.
const DESCRIBE_FACE: f32 = 28.;
/// How many suggestions show before Show All.
const FIRST_SUGGESTIONS: usize = 6;
/// The narrowest a suggestion card gets before a row holds one fewer.
const CARD_MIN_WIDTH: f32 = 200.;

use super::{OWN_WAY as DEFAULT_TONE, OWN_WAY_DESCRIPTION as DEFAULT_TONE_LINE};

impl BotsView {
    /// New Bot, as the box offers it.
    pub(super) fn new_page(&mut self, templates: &Templates, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let creating = self.form.creating;
        let form = div()
            .w_full()
            .max_w(px(FORM_WIDTH))
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(self.new_name_field(cx))
            .child(self.new_job_field(cx))
            .child(self.new_pickers(templates, cx))
            .child(
                div()
                    .pt(space::S2)
                    .flex()
                    .justify_center()
                    .child(Button::new("new-create", "Create Bot").primary().size(ButtonSize::Large).pill().loading(creating).on_click(cx.listener(|this, _, _, cx| this.act(Act::Create, cx)))),
            )
            .children(self.form.error.clone().map(|error| div().flex().justify_center().child(kuvo_ui::Notice::said("new-error", kuvo_ui::Tone::Error, error))));
        div()
            .id("new-bot-scroll")
            .size_full()
            .bg(c.sidebar)
            .overflow_y_scroll()
            .track_scroll(&self.new_scroll)
            .child(
                div()
                    .w_full()
                    .px(space::S8)
                    .pt(space::S4)
                    .pb(space::S10)
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().w_full().flex().justify_end().child(Button::new("new-cancel", "Cancel").ghost().quiet().disabled(creating).on_click(cx.listener(|this, _, _, cx| this.act(Act::CancelNew, cx)))))
                    .children(self.new_describe_field(cx))
                    .child(div().pt(space::S1).child(self.new_look(templates, cx)))
                    .child(div().h(space::S6))
                    .child(form)
                    .child(div().h(space::S8))
                    .children(self.new_suggestions(templates, cx))
                    .children(self.new_import(cx)),
            )
            .into_any_element()
    }

    /// The bot in a sentence, for Chief or a session to put on a card: the box says who, and why.
    /// Not drawn with a box from before: the form below makes one too.
    fn new_describe_field(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let looking = kuvo_box::bots::Describe { looking: true, words: "Looking for Chief".into(), ..Default::default() };
        let said = match &self.describe {
            Reading::Ready(said) => said.clone()?,
            _ => looking,
        };
        let look = said.bot.as_deref().and_then(|bot| Some((bot.to_owned(), self.look_of(bot)?)));
        let mark = match (look, said.looking) {
            (Some((bot, look)), _) => crate::areas::bot_face(&bot, &look, px(DESCRIBE_FACE)),
            (None, true) => crate::groups::chat::blank_face(px(DESCRIBE_FACE)),
            (None, false) => Icon::new(IconName::Message).size(IconSize::Nav).color(cx.theme().colors.icon).into_any_element(),
        };
        let line = match &self.describe_error {
            Some(error) => AnswerLine::new("describe-line", AnswerKind::Failed, error.clone()),
            None => AnswerLine::new("describe-line", AnswerKind::Hint, said.words.clone()),
        };
        let label = said.button.clone().unwrap_or_else(|| "Ask Chief".into());
        let send = Button::new("new-describe", label).pill().loading(self.describing).disabled(said.looking || self.form.creating)
            .on_click(cx.listener(|this, _, _, cx| this.act(Act::Describe, cx)));
        let c = &cx.theme().colors;
        Some(
            div().w_full().max_w(px(FORM_WIDTH)).pt(space::S2).pb(space::S5).flex().flex_col().gap(space::S5)
                .child(kuvo_ui::TextInput::new(&self.new_describe).selector("new-describe-field").grows().leading(mark).trailing(send).line(line))
                .child(div().flex().justify_center().text_ui(TypeSize::Caption).text_color(c.text_muted).child("or fill it in yourself"))
                .into_any_element(),
        )
    }

    /// A quiet way to Import Bots, at the foot, where New Bot's computer brings bots over.
    fn new_import(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        // (The other app is on the computer this window is on: Runs on is where a new bot lives.)
        if !self.client.imports_bots() {
            return None;
        }
        let c = cx.theme().colors.clone();
        Some(
            div()
                .debug_selector(|| "new-import".into())
                .pt(space::S8)
                .flex()
                .items_center()
                .gap(space::S1)
                .text_ui(TypeSize::Caption)
                .text_color(c.text_muted)
                .child("Switching from another bot app?")
                .child(
                    div()
                        .id("new-import-link")
                        .debug_selector(|| "new-import-link".into())
                        .flex()
                        .items_center()
                        .gap(space::S0_5)
                        .tab_index(0)
                        .cursor_pointer()
                        .text_color(c.text)
                        .hover(|s| s.underline())
                        .child("Bring your bots over")
                        .child(kuvo_ui::OpensMark::new().small())
                        .on_click(cx.listener(|this, _, _, cx| this.act(Act::ImportBots, cx))),
                )
                .into_any_element(),
        )
    }

    /// The bot as it will look, large, with the box's colours and its shapes (in that colour) under it.
    fn new_look(&self, templates: &Templates, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let tone = c.art.bot.clone();
        let Some(look) = self.form_look() else { return div().into_any_element() };
        let looks = &templates.looks;
        let colors = looks.colors.iter().map(|color| {
            let on = *color == look.color;
            let selector = format!("new-color-{color}");
            let picked = color.clone();
            let named = crate::queue::marks::color_name(color);
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .size(px(26.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::PILL)
                .border_2()
                .border_color(if on { c.text } else { gpui::transparent_black() })
                .tab_index(0)
                .cursor_pointer()
                .focus_visible(|s| s.border_color(c.accent))
                .tooltip(move |_, cx| Tooltip::new(named.clone()).build(cx))
                .on_click(cx.listener(move |this, _, _, cx| this.act(Act::FormColor(picked.clone()), cx)))
                .child(div().size(px(18.)).rounded(radius::PILL).bg(kuvo_ui::bot::face_fill(kuvo_ui::bot::Shape::of(&look.shape), color, &tone)))
        });
        let shapes = looks.shapes.iter().map(|shape| {
            let on = *shape == look.shape;
            let selector = format!("new-shape-{shape}");
            let picked = shape.clone();
            let preview = Look { shape: shape.clone(), ..look.clone() };
            let named = super::capitalized(shape);
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .size(px(36.))
                .flex()
                .items_center()
                .justify_center()
                .rounded(radius::NAV)
                .border_1()
                .tab_index(0)
                .cursor_pointer()
                .when(on, |d| d.bg(c.card).border_color(c.accent).shadow(cx.theme().card_shadow()))
                .when(!on, |d| d.border_color(gpui::transparent_black()).hover(|s| s.bg(c.hover)))
                .focus_visible(|s| s.border_color(c.accent))
                .tooltip(move |_, cx| Tooltip::new(named.clone()).build(cx))
                .on_click(cx.listener(move |this, _, _, cx| this.act(Act::FormShape(picked.clone()), cx)))
                .child(profile_face(&format!("new-shape-face-{shape}"), &preview, px(22.)))
        });
        div()
            .debug_selector(|| "new-look".into())
            .flex()
            .flex_col()
            .items_center()
            .child(div().debug_selector(|| "new-face".into()).child(profile_face("new-bot", &look, px(FACE_SIZE))))
            .child(div().pt(space::S4).flex().flex_wrap().items_center().justify_center().gap(space::S1_5).children(colors))
            .child(div().pt(space::S2).flex().flex_wrap().items_center().justify_center().gap(space::S1_5).children(shapes))
            .into_any_element()
    }

    fn new_name_field(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(label("Name", cx))
            .child(kuvo_ui::TextInput::new(&self.new_name).selector("new-name-field"))
            .into_any_element()
    }

    /// What it should help with; started from a suggestion, it says which, with Clear.
    fn new_job_field(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let from = self.form_template().map(|template| template.name.clone());
        div()
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(space::S2)
                    .child(label("What should it help with?", cx))
                    .children(from.map(|name| {
                        div()
                            .debug_selector(|| "new-from".into())
                            .flex()
                            .items_center()
                            .gap(space::S1_5)
                            .text_ui(TypeSize::Caption)
                            .child(div().text_color(c.text_muted).child(format!("From {name}")))
                            .child(div().text_color(c.text_faint).child("·"))
                            .child(
                                div()
                                    .id("new-template-clear")
                                    .debug_selector(|| "new-template-clear".into())
                                    .tab_index(0)
                                    .cursor_pointer()
                                    .text_color(c.accent_text)
                                    .hover(|s| s.underline())
                                    .child("Clear")
                                    .on_click(cx.listener(|this, _, _, cx| this.act(Act::PickTemplate(None), cx))),
                            )
                    })),
            )
            .child(kuvo_ui::TextInput::new(&self.new_job).selector("new-job-field").multi_line(3))
            .into_any_element()
    }

    /// Model, personality and computer: one row, each showing its default until changed.
    fn new_pickers(&mut self, templates: &Templates, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let icon = |name: IconName, picked: bool| Icon::new(name).size(IconSize::XSmall).color(if picked { c.icon_on } else { c.icon }).into_any_element();

        let model = crate::shot_points::capture("new-model-menu".into(), div().child(self.new_model(cx)));

        // Personality: the default tone, or one of the box's, each with its whole description.
        let personality = self.form_personality();
        let picked = personality.as_ref().and_then(|id| templates.personalities.iter().find(|each| &each.id == id));
        let mut choices = vec![(DEFAULT_TONE.to_owned(), DEFAULT_TONE_LINE.to_owned(), Act::FormPersonality(None), personality.is_none())];
        choices.extend(templates.personalities.iter().map(|each| (each.name.clone(), each.description.clone(), Act::FormPersonality(Some(each.id.clone())), personality.as_ref() == Some(&each.id))));
        let shown = picked.map(|each| each.name.clone()).unwrap_or_else(|| DEFAULT_TONE.to_owned());
        let trigger = pill("new-personality", icon(IconName::Sparkle, picked.is_some()), shown, picked.is_some());
        let personality = self.menu_popover("new-personality-popover".into(), trigger, choices, true, cx);

        // Computer: where it lives and works (an away one listed, and can't be picked).
        let computers: Vec<_> = if self.runs_on.len() > 1 {
            self.runs_on
                .iter()
                .map(|row| {
                    let key = (!row.here).then(|| row.computer.id.clone());
                    let said = if !row.away { String::new() } else if row.updating { "Updating…".to_owned() } else { row.last_seen.map(|seen| format!("seen {}", crate::time::relative(seen, self.runs_on_now, crate::time::Direction::Past).short)).unwrap_or_else(|| "Away".into()) };
                    let checked = key == self.form.on;
                    (self.runs_on_name(key.as_deref()), said, Act::FormRunsOn(key), checked)
                })
                .collect()
        } else {
            vec![(self.runs_on_name(None), String::new(), Act::FormRunsOn(None), self.form.on.is_none())]
        };
        let elsewhere = self.form.on.is_some();
        let computer_name = self.runs_on_name(self.form.on.as_deref());
        let trigger = pill("new-runs-on", icon(IconName::Computer, elsewhere), computer_name.clone(), elsewhere)
            .min_width(px(120.)).max_width(px(120.)).tooltip(computer_name);
        // Keep the tab stop from taking the caret before the menu records where to return it.
        let computer = div()
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .child(self.menu_popover("new-runs-on-popover".into(), trigger, computers, false, cx));

        div()
            .debug_selector(|| "new-pickers".into())
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap(space::S1_5)
            .child(model)
            .child(personality)
            .child(computer)
            .into_any_element()
    }

    fn new_model(&self, cx: &mut Context<Self>) -> AnyElement {
        let color = cx.theme().colors.icon;
        let icon = || Icon::new(IconName::Bot).size(IconSize::XSmall).color(color).into_any_element();
        // Model: the box's starting model unless another's picked.
        let width = px(168.);
        let unavailable = |label: &str| {
            pill("new-model", icon(), label.into(), false)
                .min_width(width).max_width(width).disabled(true)
        };
        let starting = match (&self.starting, &self.offered) {
            (Reading::Failed(why), _) | (_, Reading::Failed(why)) => return unavailable("Models unavailable").tooltip(why.clone()).into_any_element(),
            (Reading::NotYet, _) | (_, Reading::NotYet) => return unavailable("Reading…").into_any_element(),
            (Reading::Ready(starting), Reading::Ready(_)) => starting,
        };
        let model = self.form.model.clone().or_else(|| starting.clone());
        let model_name = |model: &kuvo_box::typed::ModelRef| self.model_name(model).unwrap_or_else(|| model.id.clone());
        // (An effort picked for it shows beside it, as on a bot's page.)
        let effort = self.form.model.as_ref().and_then(|model| kuvo_box::models::effort_beside(model.variant.as_deref(), None));
        let shown = match (model.as_ref().map(model_name), effort) {
            (Some(name), Some(effort)) => format!("{name} · {effort}"),
            (Some(name), None) => name,
            (None, _) => "Picked for you".into(),
        };
        let mark = model.as_ref().and_then(|model| super::page::model_mark(&model.provider_id, IconSize::XSmall)).unwrap_or_else(icon);
        // (Its first row, the box's own: "Default · Opus", its provider's mark, nothing crowding it.)
        let unset = (starting.as_ref().map(|starting| format!("Default · {}", model_name(starting))).unwrap_or_else(|| "Picked for you".into()), String::new());
        let open = self.model_opener(self.form.model.clone(), Some(unset), cx);
        let trigger = pill("new-model", mark, shown.clone(), true).min_width(width).max_width(width).tooltip(shown);
        PopoverMenu::view("new-model-popover", trigger, open).into_any_element()
    }

    /// The box's suggestions as cards, the first few unless all are asked for, and the way to the
    /// Marketplace's ready-made bots.
    fn new_suggestions(&self, templates: &Templates, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let marketplace = self.client.drawn_gate().has("marketplace");
        let total = templates.templates.len();
        let market = marketplace.then(|| Button::new("new-marketplace", "Browse Marketplace").ghost().quiet().opens().size(ButtonSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.act(Act::Marketplace, cx))));
        let status = match &self.starting {
            Reading::NotYet => Some(kuvo_ui::small::LoadingLabel::new("new-catalog-loading", "Loading…").into_any_element()),
            Reading::Failed(why) => Some(kuvo_ui::CouldntLoad::new("new-catalog-failed", why.clone()).line()
                .on_retry(cx.listener(|this, _, _, cx| this.act(Act::TryAgain, cx))).into_any_element()),
            Reading::Ready(_) => None,
        };
        if let Some(status) = status {
            return Some(div().flex().flex_col().items_center().gap(space::S2).children(market).child(status).into_any_element());
        }
        if total == 0 {
            return market.map(IntoElement::into_any_element);
        }
        let all = self.form.all_suggestions || total <= FIRST_SUGGESTIONS;
        let shown: Vec<&Template> = templates.templates.iter().take(if all { total } else { FIRST_SUGGESTIONS }).collect();
        // As many in a row as fit (three at most), as wide as it was last drawn.
        let width = self.suggestions_width.get();
        let columns = ((f32::from(width) + f32::from(space::S3)) / (CARD_MIN_WIDTH + f32::from(space::S3))).floor().clamp(1., 3.) as usize;
        let rows = shown.chunks(columns).map(|row| {
            div()
                .w_full()
                .flex()
                .items_stretch()
                .gap(space::S3)
                .children(row.iter().map(|template| self.suggestion_card(template, cx)))
                // (A short last row keeps the cards' width.)
                .children((row.len()..columns).map(|_| div().flex_1().min_w_0()))
        }).collect::<Vec<_>>();
        let link = |id: &'static str, words: String, act: Act| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex()
                .items_center()
                .gap(space::S0_5)
                .tab_index(0)
                .cursor_pointer()
                .text_color(c.text_muted)
                .hover(|s| s.text_color(c.text))
                .child(words)
                .on_click(cx.listener(move |this, _, _, cx| this.act(act.clone(), cx)))
        };
        let more = (total > FIRST_SUGGESTIONS).then(|| {
            if self.form.all_suggestions { link("new-show-all", "Show Fewer".into(), Act::AllSuggestions(false)) } else { link("new-show-all", format!("Show All ({total})"), Act::AllSuggestions(true)) }
        });
        let measured = self.suggestions_width.clone();
        Some(
            div()
                .debug_selector(|| "new-suggestions".into())
                .relative()
                .w_full()
                .max_w(px(SUGGESTIONS_WIDTH))
                .flex()
                .flex_col()
                .child(Divider::horizontal())
                .child(
                    ListHeader::new("new-suggestions-heading", "Suggestions").end_slot(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .text_ui(TypeSize::Caption)
                            .children(more)
                            .when(total > FIRST_SUGGESTIONS && marketplace, |d| d.child(div().text_color(c.text_faint).child("·")))
                            .children(market),
                    ),
                )
                .child(div().flex().flex_col().gap(space::S3).children(rows))
                .child(
                    gpui::canvas(
                        move |bounds, window, _| {
                            if measured.get() != bounds.size.width {
                                measured.set(bounds.size.width);
                                window.refresh();
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .into_any_element(),
        )
    }

    fn suggestion_card(&self, template: &Template, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let picked = self.form.template.as_ref() == Some(&template.id);
        let id = template.id.clone();
        let look = template.look.clone().or_else(|| self.form_look());
        let card = kuvo_ui::OptionCard::new(format!("new-suggestion-{}", template.id), template.name.clone())
            .mark(kuvo_ui::OptionMark::None)
            .compact()
            .description(template.job.clone())
            .selected(picked)
            .on_click(cx.listener(move |this, _, _, cx| this.act(Act::PickTemplate(Some(id.clone())), cx)));
        let card = match look {
            Some(look) => card.leading(profile_face(&format!("new-suggestion-face-{}", template.id), &look, px(36.))),
            None => card,
        };
        let card = if picked { card.title_end(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.accent_text)) } else { card };
        div().flex_1().min_w_0().child(card).into_any_element()
    }
}

/// A field's name, over it.
fn label(words: &'static str, cx: &App) -> gpui::Div {
    div().text_ui(TypeSize::Small).medium().text_color(cx.theme().colors.text_muted).child(words)
}

/// One of the picker row's: its icon, what's chosen (stronger once it's not the default) and a
/// chevron. `key`-menu, for tests.
fn pill(key: &str, icon: AnyElement, shown: String, chosen: bool) -> kuvo_ui::Dropdown {
    kuvo_ui::Dropdown::new(format!("{key}-menu"), shown.clone())
        .chip()
        .tab_stop()
        .leading(icon)
        .max_width(px(240.))
        .muted(!chosen)
        .value_selector(format!("{key}-value-{shown}"))
}
