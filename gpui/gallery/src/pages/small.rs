use std::time::Duration;

use gpui::{AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement, Pixels, Styled, Window, canvas, div, prelude::FluentBuilder as _, px};
use kuvo_ui::{
    ActiveTheme, Avatar, AvatarFrame, AvatarSize, ChangedLine, Disclosure, DotSize, EndKept, Icon, IconName, IconSize, Meter, PathLine, ScrollFade,
    LineWords, MessageActions, MessageFace, TextRole, PlaceLine, QuoteChip, StatusDot, StatusMark, StepCount, StyledType, Tab, TypeSize, UnderlineTabs, WayBack, Worker, WorkingLine, bot_message_inset,
    bot::{Actor, Attention, Expression, Look, Manner, Material, Moment, Motion, Movement, Pose, Shape, State, Wears, paint_bot, seed_of},
    row::ListRow,
    small::{Checkbox, Chip, ChipTone, FilterChip, Switch, count_badge, spinner, words_action},
    theme::{radius, space},
};

use crate::{row_card, Gallery, page as frame, section};

/// The values the page's switches and checkboxes show.
pub struct Settings {
    pub notify: bool,
    pub sleep: bool,
    pub include: [bool; 3],
}

impl Default for Settings {
    fn default() -> Self {
        Self { notify: true, sleep: false, include: [true, false, true] }
    }
}

pub fn page(settings: &Settings, _window: &mut Window, cx: &mut Context<Gallery>) -> AnyElement {
    let toggles = toggles(settings, cx).into_any_element();
    let ends = ends(cx).into_any_element();
    frame(
        "Small pieces",
        "Switches for settings that apply at once, checkboxes for choices confirmed later, and the small marks: chips, status dots, avatars and the frames that hold faces, meters, the disclosure chevron, underline tabs, scroll fades and path lines.",
        vec![
            section("Switches and checkboxes", toggles, cx),
            section("Chips and badges", chips(cx), cx),
            section("Status dots", dots(cx), cx),
            section("Avatars and faces", avatars(cx), cx),
            section("The line of an agent at work", working(), cx),
            section("What a face acts out", acts(cx), cx),
            section("A bot’s message", bot_message(cx), cx),
            section("A bot’s part elsewhere", places(cx), cx),
            section("What an agent changed", changed(), cx),
            section("Meters, chevrons and spinners", meters(cx), cx),
            section("Tabs, fades and path lines", tabs(cx), cx),
            section("The opens mark and breadcrumbs, a solid chip, key caps, and steps", opens(cx), cx),
            section("Status marks, check marks and quote chips", ends, cx),
        ],
        cx,
    )
}

fn toggles(settings: &Settings, cx: &mut Context<Gallery>) -> impl IntoElement + use<> {
    let gallery = cx.entity().downgrade();
    let set = move |f: fn(&mut Settings, bool)| {
        let gallery = gallery.clone();
        move |on: bool, _: &mut Window, cx: &mut App| {
            gallery
                .update(cx, |g, cx| {
                    f(&mut g.demos.settings, on);
                    cx.notify();
                })
                .ok();
        }
    };
    let c = &cx.theme().colors;
    let include = |ix: usize, label: &'static str| {
        Checkbox::new(("include", ix), settings.include[ix]).label(label).on_change(set(match ix {
            0 => |s: &mut Settings, on| s.include[0] = on,
            1 => |s: &mut Settings, on| s.include[1] = on,
            _ => |s: &mut Settings, on| s.include[2] = on,
        }))
    };
    div()
        .flex()
        .gap(space::S8)
        .items_start()
        .child(div().flex_1().child(row_card(
            [
                ListRow::new("s-notify", "Tell me when an agent needs me")
                    .description("A notification on this Mac and your phone")
                    .end_slot(Switch::new("sw-notify", settings.notify).on_change(set(|s, on| s.notify = on)))
                    .into_any_element(),
                ListRow::new("s-sleep", "Keep working when this Mac sleeps")
                    .description("Off")
                    .end_slot(Switch::new("sw-sleep", settings.sleep).on_change(set(|s, on| s.sleep = on)))
                    .into_any_element(),
                ListRow::new("s-locked", "Share usage with your team")
                    .below(kuvo_ui::Empty::new("s-locked-why", "Your organisation decides this").icon(IconName::Info).reason())
                    .end_slot(Switch::new("sw-locked", true).disabled(true))
                    .into_any_element(),
                ListRow::new("s-beta", "Try features before they're finished")
                    .description("Not available on this plan")
                    .end_slot(Switch::new("sw-beta", false).disabled(true))
                    .into_any_element(),
            ],
            cx,
        )))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(space::S3)
                .w(px(260.))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child("Include in the summary"))
                .child(include(0, "Open issues"))
                .child(include(1, "Pull requests waiting on you"))
                .child(include(2, "Sessions that finished overnight"))
                .child(Checkbox::new("include-x", false).label("Billing (needs admin)").disabled(true))
                .child(Checkbox::new("include-y", true).label("Security alerts (always on)").disabled(true)),
        )
}

fn label(text: impl Into<gpui::SharedString>, cx: &App) -> gpui::Div {
    div().w(px(120.)).flex_none().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_faint).child(text.into())
}

fn line() -> gpui::Div {
    div().flex().flex_wrap().items_center().gap(space::S3)
}

fn lines(children: impl IntoIterator<Item = AnyElement>) -> impl IntoElement {
    div().flex().flex_col().gap(space::S5).children(children)
}

fn chips(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    lines([
        line()
            .child(label("Tags", cx))
            .child(Chip::new("c-all", "All"))
            .child(Chip::new("c-mine", "Assigned to me").selected(true))
            .child(Chip::new("c-arch", "Archived").selected(true).on_remove(|_, _| {}))
            .child(Chip::new("c-file", "Form.tsx").icon(IconName::File).on_remove(|_, _| {}))
            .child(Chip::new("c-key", "release").icon(IconName::Sparkle).tone(ChipTone::Accent))
            .into_any_element(),
        line()
            .child(label("Tones", cx))
            .child(Chip::new("c-det", "Detected").dot().tone(ChipTone::Success))
            .child(Chip::new("c-wait", "Waiting on you").dot().tone(ChipTone::Warning))
            .child(Chip::new("c-fail", "Failed").dot().tone(ChipTone::Danger))
            .child(Chip::new("c-acc", "New").tone(ChipTone::Accent))
            .into_any_element(),
        line()
            .child(label("Pills", cx))
            .child(Chip::new("p-label", "Design").pill().quiet().leading(StatusDot::new(c.accent).size(DotSize::Large)))
            .child(Chip::new("p-more", "+3").pill().quiet())
            .child(Chip::new("p-subs", "2/5").pill().quiet().leading(Meter::new(0.4).width(px(14.))).on_click(|_, _, _| {}).tooltip("Hide Sub-items"))
            .child(Chip::new("p-version", "0.8.0-beta.63").pill().quiet().strong())
            .child(Chip::new("p-limit", "Over the limit").pill().tone(ChipTone::Warning))
            .child(Chip::new("p-long", "A label long enough to be cut").pill().quiet().max_w(px(140.)))
            .into_any_element(),
        line()
            .child(label("Small", cx))
            .child(Chip::new("s-kind", "Asked").small().pill().quiet().icon(IconName::Message))
            .child(Chip::new("s-save", "Save 20%").small().pill().strong().tone(ChipTone::Success))
            .child(Chip::new("s-new", "New").small())
            .into_any_element(),
        line()
            .child(label("Count badges", cx))
            .child(count_badge(1, cx))
            .child(count_badge(12, cx))
            .child(count_badge(76, cx))
            .child(count_badge(240, cx))
            .into_any_element(),
        line()
            .child(label("Filters", cx))
            .child(FilterChip::new("f-all", "All").on(true))
            .child(FilterChip::new("f-open", "Open").count(Some(19)).on(true))
            .child(FilterChip::new("f-needs", "Needs you").count(Some(1)))
            .child(FilterChip::new("f-todo", "Todo").count(Some(0)).quiet(true))
            .child(FilterChip::new("f-done", "Done").count(Some(12)).on_click(|_, _, _| {}))
            .into_any_element(),
    ])
}

fn dots(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let said = |dot: StatusDot, words: &'static str| div().flex().items_center().gap(space::S1_5).child(dot).child(div().text_ui(TypeSize::Small).child(words));
    let tile = |dot: StatusDot| {
        div()
            .relative()
            .size(px(28.))
            .rounded(radius::NAV)
            .bg(c.sunken)
            .border_1()
            .border_color(c.border)
            .flex()
            .items_center()
            .justify_center()
            .child(kuvo_ui::Icon::new(IconName::Computer).color(c.icon))
            .child(div().absolute().top(px(-2.)).right(px(-2.)).child(dot.cut(c.surface, px(2.))))
    };
    lines([
        line()
            .child(label("Sizes", cx))
            .child(StatusDot::new(c.accent).size(DotSize::XSmall))
            .child(StatusDot::new(c.accent).size(DotSize::Small))
            .child(StatusDot::new(c.accent).size(DotSize::Medium))
            .child(StatusDot::new(c.accent).size(DotSize::Large))
            .into_any_element(),
        line()
            .child(label("Status", cx))
            .child(said(StatusDot::new(c.success), "Running"))
            .child(said(StatusDot::new(c.warning), "Needs you"))
            .child(said(StatusDot::new(c.danger), "Failed"))
            .child(said(StatusDot::new(c.text_faint), "Idle"))
            .into_any_element(),
        line()
            .child(label("Forms", cx))
            .child(said(StatusDot::new(c.text_faint).hollow(), "Off"))
            .child(said(StatusDot::new(c.success).halo(), "At work"))
            .child(said(StatusDot::new(c.success).size(DotSize::XSmall).halo(), "At work, small"))
            .child(tile(StatusDot::new(c.accent)))
            .child(tile(StatusDot::new(c.warning).size(DotSize::Small)))
            .into_any_element(),
    ])
}

/// A bot's face at rest, as the app draws one: its creature is the app's; the frame is kuvo_ui's.
fn face(id: &'static str, color: &'static str, shape: &'static str, size: Pixels) -> impl IntoElement {
    face_in(State::Idle, id, color, shape, size)
}

/// The same face in `state`: calm at a list's size, lively up close.
fn face_in(state: State, id: &'static str, color: &'static str, shape: &'static str, size: Pixels) -> impl IntoElement {
    face_of(Material::Flat, state, id, color, shape, size)
}

/// The same in a material.
fn face_of(material: Material, state: State, id: &'static str, color: &'static str, shape: &'static str, size: Pixels) -> impl IntoElement {
    let side = f32::from(size);
    let pose = Motion::settled_in(seed_of(id), "calm", state, Manner::at(side)).pose(side);
    let shape = Shape::of(shape);
    canvas(|_, _, _| (), move |bounds, _, window, cx| {
        let tone = cx.theme().colors.art.bot;
        paint_bot(id, bounds, Wears { shape, color, material }, &pose, kuvo_ui::bot::Pace::STILL, None, &tone, window, cx)
    }).size(size)
}

/// A bot's face beside its words and the actions under them.
fn bot_message(cx: &App) -> AnyElement {
    let c = &cx.theme().colors;
    let worker = || Worker::Bot { shape: Shape::Round, color: "violet".into(), material: Material::Flat };
    let message = |group: &'static str, time: &'static str, says: &'static str, shown: bool| {
        div().group(group).relative().w(px(320.)).pl(bot_message_inset()).text_role(TextRole::Reading)
            .child(MessageFace::new(worker()).beside(group))
            .child(div().child(says))
            .child(MessageActions::new(group, group, shown, div().flex().items_center().gap(space::S3).text_ui(TypeSize::Caption).text_color(c.text_faint)
                .child("Copy").child("Quote").child(time).into_any_element()))
    };
    div().flex().gap(space::S8).items_start()
        .child(message("bot-said", "14:32", "Point at this one, or tab into it.", false))
        .child(message("bot-said-shown", "Yesterday at 23:41", "Another part of it is pointed at: they show.", true))
        .child(MessageFace::new(worker()).large())
        .into_any_element()
}

/// Where a bot has a part elsewhere: one line, by what goes on there.
fn places(cx: &App) -> AnyElement {
    let place = |id: &'static str, asks: bool, name: &'static str, says: Option<&'static str>| {
        let mark = if asks { StatusDot::new(cx.theme().colors.warning).into_any_element() } else { Icon::new(IconName::Bots).size(IconSize::XSmall).color(cx.theme().colors.text_faint).into_any_element() };
        PlaceLine::new(id, mark, name, says.map(Into::into), |_, _| {})
    };
    div().w(px(360.)).flex().flex_col().gap(space::S1)
            .child(place("place-works", false, "The next beta", Some("Foreman is answering")))
            .child(place("place-asks", true, "Pricing", Some("Needs your answer")))
            .child(place("place-unknown", false, "Launch posts", None))
        .into_any_element()
}

/// What an agent changed at once, by how it can be taken back.
fn changed() -> AnyElement {
    let undo = |pressed| WayBack::Undo { on: std::rc::Rc::new(|_, _| {}), pressed };
    let line = |id: &'static str, says: Option<&'static str>, back| ChangedLine::new(id, "Job changed", says.map(Into::into), back, |_, _| {});
    div().w(px(520.)).flex().flex_col().gap(space::S1)
        .child(line("changed-undo", Some("1 session at once on the Claude plan"), undo(false)))
        .child(line("changed-pointed", Some("1 session at once on the Claude plan"), undo(false)).hovered(true))
        .child(line("changed-pressed", Some("1 session at once on the Claude plan"), undo(true)))
        .child(line("changed-undone", Some("1 session at once on the Claude plan"), WayBack::Undone))
        .child(line("changed-since", None, WayBack::None))
        .child(line("changed-long", Some("Writes only when something needs you, never in the evening, and keeps the list in order"), undo(false)))
        .child(line("changed-failed", None, undo(false)).failed(Some("Couldn’t undo it. Try again.".into())))
        .into_any_element()
}

/// The one line under a conversation while its agent works, in every state: a bot's face, or its
/// provider's logo with the turn's steps; and as a group chat says it.
fn working() -> impl IntoElement {
    let wears = |shape, color: &'static str| Worker::Bot { shape, color: color.into(), material: Material::Flat };
    let bot = || wears(Shape::Round, "violet");
    let states = [
        (Look::Start, ""),
        (Look::Think, "Thinking"),
        (Look::Read, "Reading files"),
        (Look::Search, "Searching the code"),
        (Look::Web, "Searching the web"),
        (Look::Work, "Running the tests"),
        (Look::Work, "Comparing this week’s totals with the last week’s"),
        (Look::Wait, "Waiting for a subagent"),
        (Look::Again, "Trying again"),
        (Look::You, "Needs your answer"),
        (Look::Ok, "Needs your OK"),
        (Look::Shut, "No word for 2 min"),
        (Look::Shut, "Can’t reach Studio Mini"),
    ];
    let since = std::time::Instant::now().checked_sub(Duration::from_secs(125));
    let lines = |who: &'static str, worker: Worker, counts: bool| {
        div().w(px(320.)).flex().flex_col().gap(space::S1).children(states.into_iter().enumerate().map(move |(n, (look, words))| {
            WorkingLine::new((who, n), worker.clone(), look, LineWords::new(words))
                .why((n == 2).then(|| "Working for Kuvo Foreman".into()))
                .since(since)
                .steps(counts.then(|| StepCount::new(("steps-of", n), Some(n + 1), false)))
        }))
    };
    let (ren, wren, neon) = (|| wears(Shape::Round, "coral"), || wears(Shape::Capsule, "lime"), || wears(Shape::Gem, "violet"));
    let group = [
        (vec![ren()], Look::Read, LineWords::of("Ren", "is reading files")),
        (vec![ren(), wren()], Look::Work, LineWords::of("Ren and Wren", "are working")),
        (vec![ren(), wren(), neon()], Look::Work, LineWords::of("Ren, Wren and Neon", "are working")),
        (vec![ren()], Look::You, LineWords::of("Ren", "needs your answer")),
        (vec![ren()], Look::Shut, LineWords::of("Ren", "has been quiet for 2 min")),
    ];
    let group = div().w(px(320.)).flex().flex_col().gap(space::S1).children(group.into_iter().enumerate().map(|(n, (workers, look, words))| {
        WorkingLine::several(("group-at-work", n), workers, look, words).lead(space::S6)
    }));
    div()
        .flex()
        .gap(space::S8)
        .items_start()
        .child(div().flex().flex_col().gap(space::S4).child(lines("bot-at-work", bot(), false)).child(group))
        .child(lines("agent-at-work", Worker::Agent("anthropic".into()), true))
        .child(div().flex().flex_col().gap(space::S1).child(StepCount::new("steps-folded", Some(8), false)).child(StepCount::new("steps-open", Some(8), true)).child(StepCount::new("steps-thought", Some(0), false).saying("Thought")))
}

/// Each movement with each expression, in the one picture of it where nothing may move, and each moment
/// in pictures as it goes.
fn acts(cx: &App) -> impl IntoElement {
    let side = px(40.);
    let posed = |pose: Pose, material: Material| {
        div().size(side).m(space::S1).child(canvas(|_, _, _| (), move |bounds, _, window, cx| {
            let tone = cx.theme().colors.art.bot.clone();
            paint_bot("acts", bounds, Wears { shape: Shape::Round, color: "violet", material }, &pose, kuvo_ui::bot::Pace::STILL, None, &tone, window, cx)
        }).size_full())
    };
    let movements = Expression::ALL.into_iter().map(|expression| {
        line().child(label(format!("{expression:?}"), cx)).children(Movement::ALL.into_iter().map(|movement| posed(Actor::new(movement, expression).picture(), Material::Flat))).into_any_element()
    });
    let materials = Material::ALL.into_iter().skip(1).map(|material| {
        line().child(label(material.name(), cx)).children(Movement::ALL.into_iter().map(|movement| posed(Actor::new(movement, Expression::Own).picture(), material))).into_any_element()
    });
    const PICTURES: usize = 10;
    let moments = Moment::ALL.into_iter().map(|moment| {
        let mut actor = Actor::new(Movement::Rest, Expression::Own);
        actor.play(moment);
        line().child(label(format!("{moment:?}"), cx)).children((0..PICTURES).map(|_| {
            actor.step(moment.length() / (PICTURES + 1) as f32);
            posed(actor.pose(), Material::Flat)
        })).into_any_element()
    });
    let attentions = line().child(label("Turned to", cx)).children(Attention::ALL.into_iter().map(|attention| {
        let mut actor = Actor::new(Movement::Rest, Expression::Own);
        actor.attend(Some(attention));
        actor.step(1.);
        actor.step(1.);
        posed(actor.pose(), Material::Flat)
    })).into_any_element();
    lines(movements.chain(materials).chain(moments).chain([attentions]).collect::<Vec<_>>())
}

fn avatars(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let sizes = [AvatarSize::Tiny, AvatarSize::XSmall, AvatarSize::Small, AvatarSize::Title, AvatarSize::Medium, AvatarSize::Large, AvatarSize::XLarge, AvatarSize::Card];
    lines([
        line()
            .child(label("Face sizes", cx))
            .children(sizes.into_iter().map(|size| AvatarFrame::new(size).child(face("mira", "violet", "round", size.pixels()))))
            .into_any_element(),
        line()
            .child(label("Faces in lists", cx))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "violet", "round", px(40.))))
            .into_any_element(),
        line()
            .child(label("Faces up close", cx))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "violet", "round", px(72.))))
            .into_any_element(),
        line()
            .child(label("Plush", cx))
            .children(State::ALL.iter().map(|&state| face_of(Material::Plush, state, "mira", "violet", "round", px(72.))))
            .children(State::ALL.iter().map(|&state| face_of(Material::Plush, state, "mira", "violet", "round", AvatarSize::Small.pixels())))
            .into_any_element(),
        line()
            .child(label("Sticker", cx))
            .children(State::ALL.iter().map(|&state| face_of(Material::Sticker, state, "mira", "violet", "round", px(72.))))
            .children(State::ALL.iter().map(|&state| face_of(Material::Sticker, state, "mira", "violet", "round", AvatarSize::Small.pixels())))
            .into_any_element(),
        line()
            .child(label("Matrix", cx))
            .children(State::ALL.iter().map(|&state| face_of(Material::Matrix, state, "mira", "violet", "round", px(72.))))
            .children(State::ALL.iter().map(|&state| face_of(Material::Matrix, state, "mira", "violet", "round", AvatarSize::Small.pixels())))
            .into_any_element(),
        line()
            .child(label("Black", cx))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "black", "round", px(72.))))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "black", "round", AvatarSize::Small.pixels())))
            .children(Material::ALL.iter().flat_map(|&material| [px(72.), AvatarSize::Small.pixels()].map(|size| face_of(material, State::Idle, "mira", "black", "round", size))))
            .into_any_element(),
        line()
            .child(label("White", cx))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "white", "round", px(72.))))
            .children(State::ALL.iter().map(|&state| face_in(state, "mira", "white", "round", AvatarSize::Small.pixels())))
            .children(Material::ALL.iter().flat_map(|&material| [px(72.), AvatarSize::Small.pixels()].map(|size| face_of(material, State::Idle, "mira", "white", "round", size))))
            .into_any_element(),
        line()
            .child(label("Colours to pick", cx))
            .child(kuvo_ui::bot::swatch_rows(
                ["mint", "sky", "indigo", "violet", "pink", "coral", "orange", "amber", "lime", "graphite", "black", "white"]
                    .map(|color| kuvo_ui::bot::swatch(Shape::Round, color, &c.art.bot, px(22.)).into_any_element())
                    .into(),
                space::S3,
            ))
            .into_any_element(),
        line()
            .child(label("Frames", cx))
            .child(AvatarFrame::blank(AvatarSize::Medium))
            .child(AvatarFrame::new(AvatarSize::Large).disc().child(kuvo_ui::Icon::new(IconName::Bot).color(c.icon)))
            .child(AvatarFrame::new(AvatarSize::XLarge).edge().child(kuvo_ui::Icon::new(IconName::Folder).color(c.icon)))
            .child(div().flex().children(["mira", "ops", "sam"].into_iter().enumerate().map(|(ix, id)| {
                div().when(ix > 0, |d| d.ml(px(-6.))).child(AvatarFrame::new(AvatarSize::Small).ring(c.surface).child(face(id, ["violet", "mint", "coral"][ix], ["round", "square", "drop"][ix], AvatarSize::Small.pixels())))
            })))
            .child(AvatarFrame::new(AvatarSize::XLarge).child(face("ops", "mint", "square", AvatarSize::XLarge.pixels())).status(c.success))
            .into_any_element(),
        line()
            .child(label("Initials", cx))
            .child(Avatar::new("Mira").size(AvatarSize::Small))
            .child(Avatar::new("Kuvo Foreman").size(AvatarSize::Medium).edge())
            .child(Avatar::new("Sam Rivera").size(AvatarSize::Large).status(c.success))
            .child(Avatar::new("Research Bot").size(AvatarSize::XLarge).edge().status(c.warning))
            .child(Avatar::new("Ops").size(AvatarSize::Card).colored())
            .into_any_element(),
    ])
}

fn meters(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let meter = |words: &'static str, meter: Meter| div().w(px(220.)).flex().flex_col().gap(space::S1).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words)).child(meter);
    lines([
        line()
            .child(label("Meters", cx))
            .child(meter("Empty", Meter::new(0.)))
            .child(meter("Calm, 42%", Meter::new(0.42).color(c.success)))
            .child(meter("Near its end, 86%", Meter::new(0.86).color(c.warning)))
            .into_any_element(),
        line()
            .child(label("", cx))
            .child(meter("Used up", Meter::new(1.).used_up(true)))
            .child(meter("Thin, with a tick", Meter::new(0.55).thin().color(c.text_muted).tick(Some(0.8), c.border_strong)))
            .child(meter("Full", Meter::new(1.)))
            .child(meter("Not known, on a popover", Meter::unknown().raised()))
            .into_any_element(),
        line()
            .child(label("Limits", cx))
            .child({
                // (The one row a usage card draws for every limit, as each kind of reading leaves it;
                // then its pause: set, under the pointer, open where none is set, and dragged.)
                use kuvo_ui::limits::{Pause, Reading, UsageTrack};
                let pause = |at: Option<f32>, dragging| Some(Pause::new(at, dragging, |_, _, _| {}));
                let column = || div().w(px(340.)).p(space::S1).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.elevated).flex().flex_col();
                div().flex().gap(space::S4)
                    .child(column()
                        .child(UsageTrack::new("lim-calm", "5 hours", Some(0.51), Reading::Calm).words("resets in 2h 3m"))
                        .child(UsageTrack::new("lim-near", "Week", Some(0.93), Reading::Near).words("resets in 48m"))
                        .child(UsageTrack::new("lim-up", "Month", Some(1.), Reading::UsedUp).words("resets in 12d 18h"))
                        .child(UsageTrack::new("lim-old", "Fable · Week", Some(0.08), Reading::Old).words("resets in 4d 5h, read 40m ago"))
                        .child(UsageTrack::new("lim-none", "Gemini · Week", None, Reading::Old).words("reset since last read")))
                    .child(column()
                        .child(UsageTrack::new("lim-paused", "5 hours", Some(0.8), Reading::Paused).words("paused, resets in 2h 3m").pause(pause(Some(0.8), false)))
                        .child(UsageTrack::new("lim-set", "Week", Some(0.41), Reading::Calm).words("resets in 4d 5h").pause(pause(Some(0.9), false)))
                        .child(UsageTrack::new("lim-on", "Week", Some(0.41), Reading::Calm).pause(pause(Some(0.9), false)).pointed(true))
                        .child(UsageTrack::new("lim-off", "Week", Some(0.41), Reading::Calm).pause(pause(None, false)).pointed(true))
                        .child(UsageTrack::new("lim-drag", "Week", Some(0.41), Reading::Calm).pause(pause(Some(0.75), true))))
            })
            .child(kuvo_ui::limits::provider_stack(["claude", "codex", "grok"].map(|s| (s.into(), kuvo_ui::icon::Mark::of_service(s))), cx))
            .into_any_element(),
        line()
            .child(label("Chevrons", cx))
            .child(Disclosure::new(false))
            .child(Disclosure::new(true))
            .child(Disclosure::new(false).nav().strong())
            .child(Disclosure::new(true).nav().strong())
            .child(Disclosure::new(false).vertical())
            .child(Disclosure::new(true).vertical())
            .child(Disclosure::new(false).opens_up())
            .child(Disclosure::new(true).above())
            .child(Disclosure::new(true).color(c.warning_text))
            .into_any_element(),
        line()
            .child(label("Spinners", cx))
            .child(spinner("sp-nav", IconSize::Nav, c.text_muted))
            .child(spinner("sp-card", IconSize::Card, c.text_muted))
            .child(div().flex().items_center().gap(space::S2).child(spinner("sp-label", IconSize::Nav, c.accent)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Working on it…")))
            .into_any_element(),
    ])
}

fn opens(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let words = |w: &'static str, color| div().text_ui(TypeSize::Small).text_color(color).child(w);
    lines([
        line()
            .child(label("Opens", cx))
            .child(div().w(px(240.)).flex().items_center().gap(space::S3).px(space::S4).py(space::S2).rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).child(div().flex_1().child(words("projects", c.text))).child(kuvo_ui::OpensMark::new()))
            .child(div().flex().items_center().gap(space::S0_5).text_ui(TypeSize::Caption).text_color(c.text_muted).child("See all").child(kuvo_ui::OpensMark::new().small()))
            .into_any_element(),
        line()
            .child(label("Breadcrumbs", cx))
            .child(div().flex().items_center().gap(space::S2).child(words("Insights", c.text_muted)).child(kuvo_ui::OpensMark::new()).child(words("Claude Code", c.text_muted)).child(kuvo_ui::OpensMark::new()).child(words("This week", c.text)))
            .into_any_element(),
        line()
            .child(label("Solid chips", cx))
            .child(Chip::new("sc-rec", "Recommended").small().pill().strong().tone(ChipTone::Accent).solid())
            .child(Chip::new("sc-now", "Current").small().pill().strong().quiet())
            .child(Chip::new("sc-neutral", "New").small().pill().strong().solid())
            .into_any_element(),
        line()
            .child(label("Key caps", cx))
            .child(kuvo_ui::KeyCap::new("↩"))
            .child(kuvo_ui::KeyCap::new("2"))
            .child(kuvo_ui::KeyCap::new("⌘K").faint(true))
            .child(kuvo_ui::Keystrokes::new("⌘⇧M"))
            .child(kuvo_ui::Keystrokes::new("⌘K ⌘S"))
            .child(kuvo_ui::KeyCap::key("Esc"))
            .child(kuvo_ui::KeyButton::new("key-tab", "Tab", "Use this suggestion"))
            .into_any_element(),
        line()
            .child(label("Steps", cx))
            .child(Meter::steps(1, 4))
            .child(Meter::steps(2, 4))
            .child(Meter::steps(4, 4))
            .into_any_element(),
    ])
}

fn tabs(cx: &App) -> impl IntoElement {
    let c = &cx.theme().colors;
    let faded = |fade: ScrollFade, bg: gpui::Hsla, vertical: bool| {
        div()
            .relative()
            .w(px(220.))
            .h(px(72.))
            .p(space::S2)
            .rounded(radius::NAV)
            .border_1()
            .border_color(c.border)
            .bg(bg)
            .overflow_hidden()
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .when(vertical, |d| d.flex().flex_col().child("A first line of output").child("A second line of output").child("A third, cut off").child("A fourth"))
            .when(!vertical, |d| d.whitespace_nowrap().child("A pasted line that runs on past the edge of its card"))
            .child(fade)
    };
    lines([
        line()
            .child(label("Underline tabs", cx))
            .child(
                div().w(px(420.)).child(
                    UnderlineTabs::new("g-tabs")
                        .tab(Tab::new("g-tab-general", "General").selected(true))
                        .tab(Tab::new("g-tab-agents", "Agents"))
                        .tab(Tab::new("g-tab-storage", "Storage"))
                        .tab(Tab::new("g-tab-updates", "Updates")),
                ),
            )
            .into_any_element(),
        line()
            .child(label("Tab preview", cx))
            .child(div().w(px(160.)).child(
                kuvo_ui::tabs::tab_preview("g-new-tab", cx)
                    .flex().items_center().justify_center()
                    .child(kuvo_ui::Icon::new(IconName::Plus).size(IconSize::XLarge).color(c.icon_on)),
            ))
            .into_any_element(),
        line()
            .child(label("Scroll fades", cx))
            .child(faded(ScrollFade::bottom(c.sunken), c.sunken, true))
            .child(faded(ScrollFade::right(c.card), c.card, false))
            .into_any_element(),
        line()
            .child(label("Path lines", cx))
            .child(
                div()
                    .w(px(520.))
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .child(PathLine::new("~/Projects/website"))
                    .child(PathLine::new("/private/var/folders/x7/k2m9q4h81n_5d0rlw3c6tj8g0000gn/T/run.kuvo.code/agents/mc4-work"))
                    .child(PathLine::new(r"C:\Users\sam\AppData\Local\Temp\run.kuvo.code\agents\mc4-work").most(40).faint())
                    .child(PathLine::new("/Users/sam/Projects/kuvo/gpui/kuvo/src/settings").strong()),
            )
            .into_any_element(),
        line()
            .child(label("Names cut first in their plan", cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .text_ui(TypeSize::Caption)
                    .text_color(c.text)
                    .child(div().w(px(320.)).child(EndKept::new("Ultra · sam.reyes@studio-example.com")))
                    .child(div().w(px(200.)).child(EndKept::new("Ultra · sam.reyes@studio-example.com")))
                    .child(div().w(px(140.)).child(EndKept::new("Max · sam@studio.example · Work"))),
            )
            .into_any_element(),
    ])
}

fn ends(cx: &mut Context<Gallery>) -> impl IntoElement + use<> {
    let c = &cx.theme().colors;
    lines([
        line()
            .child(label("Status marks", cx))
            .child(StatusMark::done())
            .child(StatusMark::failed())
            .into_any_element(),
        line()
            .child(label("Said of a row", cx))
            .child(div().flex().gap_x(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted).child("Studio changed this at 21:40. It was kuvo/.").child(words_action("g-undo", "Undo", |_, _, _| {}, cx)))
            .into_any_element(),
        line()
            .child(label("Quote chips", cx))
            .child(div().w(px(320.)).child(QuoteChip::new("g-quote", 0, "What's quoted, on one line").on_remove(|_, _, _| {})))
            .child(div().w(px(320.)).child(QuoteChip::new("g-quote", 1, "A quote with a reply").with_reply(true).on_remove(|_, _, _| {})))
            .into_any_element(),
    ])
}
