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
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    menu::{PopoverMenu, Tooltip},
    theme::{radius, space},
};

use super::{Act, BotsView};
use super::page::profile_face;

/// How wide the form is, and the suggestions under it, at most.
const FORM_WIDTH: f32 = 540.;
const SUGGESTIONS_WIDTH: f32 = 820.;
const FACE_SIZE: f32 = 84.;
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
                    .child(div().pt(space::S1).child(self.new_look(templates, cx)))
                    .child(div().h(space::S6))
                    .child(form)
                    .child(div().h(space::S8))
                    .children(self.new_suggestions(templates, cx))
                    .children(self.new_import(cx)),
            )
            .into_any_element()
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
                        .child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_faint))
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
                .child(div().size(px(18.)).rounded(radius::PILL).bg(kuvo_ui::bot::swatch(color, &tone)))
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
        let c = cx.theme().colors.clone();
        div()
            .flex()
            .flex_col()
            .gap(space::S1_5)
            .child(label("Name", cx))
            .child(
                div()
                    .debug_selector(|| "new-name-field".into())
                    .min_h(px(38.))
                    .px(space::S3)
                    .flex()
                    .items_center()
                    .rounded(radius::NAV)
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.border_strong)
                    .child(div().flex_1().min_w_0().child(self.new_name.clone())),
            )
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
            .child(
                div()
                    .debug_selector(|| "new-job-field".into())
                    .px(space::S3)
                    .py(space::S2)
                    .rounded(radius::NAV)
                    .bg(c.surface)
                    .border_1()
                    .border_color(c.border_strong)
                    .child(self.new_job.clone()),
            )
            .into_any_element()
    }

    /// Model, personality and computer: one row, each showing its default until changed.
    fn new_pickers(&mut self, templates: &Templates, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let icon = |name: IconName, picked: bool| Icon::new(name).size(IconSize::XSmall).color(if picked { c.icon_on } else { c.icon }).into_any_element();

        // Model: the box's starting model unless another's picked.
        let starting = templates.starting().cloned();
        let model = self.form.model.clone().or_else(|| starting.clone());
        let model_name = |model: &kuvo_box::typed::ModelRef| self.model_name(model).unwrap_or_else(|| model.id.clone());
        let shown = model.as_ref().map(model_name).unwrap_or_else(|| "Picked for you".into());
        let mark = model.as_ref().and_then(|model| super::page::model_mark(&model.provider_id, IconSize::XSmall)).unwrap_or_else(|| icon(IconName::Bot, false));
        // (Its first row, the box's own: "Default · Opus", its provider's mark, nothing crowding it.)
        let unset = (starting.as_ref().map(|starting| format!("Default · {}", model_name(starting))).unwrap_or_else(|| "Picked for you".into()), String::new());
        let open = self.model_opener(self.form.model.clone(), Some(unset), cx);
        let model = PopoverMenu::view("new-model-popover", pill("new-model", mark, shown, true, cx), open);
        let model = crate::shot_points::capture("new-model-menu".into(), div().child(model));

        // Personality: the default tone, or one of the box's, each with its whole description.
        let personality = self.form_personality();
        let picked = personality.as_ref().and_then(|id| templates.personalities.iter().find(|each| &each.id == id));
        let mut choices = vec![(DEFAULT_TONE.to_owned(), DEFAULT_TONE_LINE.to_owned(), Act::FormPersonality(None), personality.is_none())];
        choices.extend(templates.personalities.iter().map(|each| (each.name.clone(), each.description.clone(), Act::FormPersonality(Some(each.id.clone())), personality.as_ref() == Some(&each.id))));
        let shown = picked.map(|each| each.name.clone()).unwrap_or_else(|| DEFAULT_TONE.to_owned());
        let trigger = pill("new-personality", icon(IconName::Sparkle, picked.is_some()), shown, picked.is_some(), cx);
        let personality = self.menu_popover("new-personality-popover".into(), trigger, choices, true, cx);

        // Computer: where it lives and works (an away one listed, and can't be picked).
        let computers: Vec<_> = if self.runs_on.len() > 1 {
            self.runs_on
                .iter()
                .map(|row| {
                    let key = (!row.here).then(|| row.computer.id.clone());
                    let said = if !row.away { String::new() } else if row.updating { "Updating…".to_owned() } else { row.last_seen.map(|seen| format!("seen {}", crate::time::ago(seen, self.runs_on_now))).unwrap_or_else(|| "Away".into()) };
                    let checked = key == self.form.on;
                    (self.runs_on_name(key.as_deref()), said, Act::FormRunsOn(key), checked)
                })
                .collect()
        } else {
            vec![(self.runs_on_name(None), String::new(), Act::FormRunsOn(None), true)]
        };
        let elsewhere = self.form.on.is_some();
        let trigger = pill("new-runs-on", icon(IconName::Computer, elsewhere), self.runs_on_name(self.form.on.as_deref()), elsewhere, cx);
        let computer = self.menu_popover("new-runs-on-popover".into(), trigger, computers, false, cx);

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

    /// The box's suggestions as cards, the first few unless all are asked for, and the way to the
    /// Marketplace's ready-made bots.
    fn new_suggestions(&self, templates: &Templates, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        let marketplace = self.client.drawn_gate().has("marketplace");
        let total = templates.templates.len();
        if total == 0 && !marketplace {
            return None;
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
        let market = marketplace.then(|| link("new-marketplace", "Browse Marketplace".into(), Act::Marketplace).child(Icon::new(IconName::ChevronRight).size(IconSize::XSmall).color(c.text_faint)));
        let measured = self.suggestions_width.clone();
        Some(
            div()
                .debug_selector(|| "new-suggestions".into())
                .relative()
                .w_full()
                .max_w(px(SUGGESTIONS_WIDTH))
                .pt(space::S5)
                .border_t_1()
                .border_color(c.border)
                .flex()
                .flex_col()
                .gap(space::S3)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(space::S3)
                        .child(label("Suggestions", cx))
                        .child(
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
                .children(rows)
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
        let selector = format!("new-suggestion-{}", template.id);
        let id = template.id.clone();
        let look = template.look.clone().or_else(|| self.form_look());
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector)
            .flex_1()
            .min_w_0()
            .p(space::S3)
            .flex()
            .items_start()
            .gap(space::S3)
            .rounded(radius::POPOVER)
            .bg(c.card)
            .border_1()
            .border_color(if picked { c.accent } else { c.border })
            .shadow(cx.theme().card_shadow())
            .tab_index(0)
            .cursor_pointer()
            .when(!picked, |d| d.hover(|s| s.border_color(c.border_strong)))
            .focus_visible(|s| s.border_color(c.accent))
            .on_click(cx.listener(move |this, _, _, cx| this.act(Act::PickTemplate(Some(id.clone())), cx)))
            .children(look.map(|look| div().flex_none().pt(px(2.)).child(profile_face(&format!("new-suggestion-face-{}", template.id), &look, px(36.)))))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(space::S0_5)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::S1)
                            .child(div().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(template.name.clone()))
                            .when(picked, |d| d.child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.accent_text))),
                    )
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(template.job.clone())),
            )
            .into_any_element()
    }
}

/// A field's name, over it.
fn label(words: &'static str, cx: &App) -> gpui::Div {
    div().text_ui(TypeSize::Small).medium().text_color(cx.theme().colors.text_muted).child(words)
}

/// One of the picker row's: its icon, what's chosen (stronger once it's not the default) and a
/// chevron. `key`-menu, for tests.
fn pill(key: &str, icon: AnyElement, shown: String, chosen: bool, cx: &App) -> gpui::Stateful<gpui::Div> {
    let c = cx.theme().colors.clone();
    let id = format!("{key}-menu");
    let selector = id.clone();
    div()
        .id(SharedString::from(id))
        .debug_selector(move || selector)
        .h(px(30.))
        .px(space::S2)
        .flex()
        .items_center()
        .gap(space::S1_5)
        .rounded(radius::NAV)
        .bg(c.card)
        .border_1()
        .border_color(c.border)
        .shadow(cx.theme().card_shadow())
        .tab_index(0)
        .cursor_pointer()
        .hover(|s| s.border_color(c.border_strong))
        .focus_visible(|s| s.border_color(c.accent))
        .child(icon)
        .child(
            div()
                .debug_selector({
                    let said = format!("{key}-value-{shown}");
                    move || said
                })
                .max_w(px(180.))
                .truncate()
                .text_ui(TypeSize::Caption)
                .when(chosen, |d| d.medium().text_color(c.text))
                .when(!chosen, |d| d.text_color(c.text_muted))
                .child(shown),
        )
        .child(Icon::new(IconName::ChevronDown).size(IconSize::Indicator).color(c.text_faint))
}
