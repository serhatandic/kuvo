//! A project's session going to another of your computers and home again, said in one card over its
//! message box: what's asked before it leaves, how far it is, and how it ended. The computers decide
//! and word it (`kuvo/moves`); what's under way is [`MovesView`]'s, so the card stays as the
//! conversation is read from the computer it went to.

use std::rc::Rc;

use gpui::{AnyElement, App, ClickEvent, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::moves::{Beside, Companions, Moving, Stays, Target, TheirFiles};
use kuvo_box::project_place::Landing;
use kuvo_ui::menu::Tooltip;
use kuvo_ui::small::{Checkbox, spinner};
use kuvo_ui::theme::space;
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconSize, Meter, Notice, Said, StyledType as _, Tone, TypeSize};

use crate::moves::{Choice, MovesView, Notice as Ended};
use crate::project_place::ProjectPlace;

/// Where a checkbox's words start: its box, then the room before them.
const UNDER_LABEL: gpui::Pixels = px(24.);

/// How much of a command is said.
const COMMAND: usize = 48;

/// How many sessions or files are named before the rest are counted.
const NAMES: usize = 3;

/// How many things can be done about what came home.
const ACTIONS: usize = 2;

/// What a conversation knows of its trips.
pub(crate) struct Shown<'a> {
    pub moves: &'a Entity<MovesView>,
    pub place: &'a Entity<ProjectPlace>,
    pub target: &'a Target,
    /// The computer the conversation is on: what's asked of its trip is asked there.
    pub client: &'a BoxClient,
    pub show_changes: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
}

impl Shown<'_> {
    /// The one card there's to say, the most pressing first: a question, what went wrong, what's
    /// under way, then what came home, and that it arrived.
    pub(crate) fn card(&self, cx: &App) -> Option<AnyElement> {
        let (view, target) = (self.moves.read(cx), self.target);
        let ended = view.trip_notice(target);
        let place = self.place.read(cx);
        let notice = if let Some(choice) = view.asking(target) {
            question(self.moves, target, choice, None, cx)
        } else if let Some((choice, account, asks)) = view.signing_in(target, cx) {
            signing_in(self.moves, target, choice, account, asks, cx)
        } else if let Some(ended) = ended.filter(|ended| !matches!(ended, Ended::Done { .. })) {
            ending(self.moves, target, ended, view.is_retrying(), cx)
        } else if let Some((choice, slow)) = view.checking(target) {
            let check = Check { slow, canceling: view.is_canceling(target), words: view.moving(target).and_then(|moving| moving.progress.clone()).or_else(|| view.waking_words(target).map(str::to_owned)) };
            if choice.asks() { question(self.moves, target, choice, Some(check), cx) } else { checking(self.moves, target, choice, check, cx) }
        } else if let Some(moving) = view.trip_under_way(target) {
            under_way(self.moves, target, moving, view.is_canceling(target), self.client, cx)
        } else if let Some(landing) = place.landing().filter(|landing| !landing.quiet) {
            self.landed(landing, place.acting(), cx)
        } else {
            // (Away, nothing is said of it: home again is picking that computer in Runs on.)
            ending(self.moves, target, ended?, false, cx)
        };
        Some(div().pb(space::S2).child(notice).into_any_element())
    }

    /// What came home, once it's been written on: a quiet line, its Undo still there.
    pub(crate) fn line(&self, cx: &App) -> Option<Said> {
        let place = self.place.read(cx);
        let landing = place.landing().filter(|landing| landing.quiet)?;
        let (words, _) = said(landing);
        Some(Said::new("landing", tone(&landing.state), words).trailing(self.actions(landing, place.acting(), true)))
    }

    /// The files at home: on their way into the folder, there, or taken out again.
    fn landed(&self, landing: &Landing, acting: Option<&str>, cx: &App) -> Notice {
        let (words, title) = said(landing);
        let (title, detail) = match title {
            Some(title) => (title, Some(words)),
            None => (words, None),
        };
        let detail = [detail, landing.why.clone()].into_iter().flatten().collect::<Vec<_>>().join(" ");
        let mut notice = Notice::inline(SharedString::from(format!("landing-{}", landing.state)), tone(&landing.state), title).callout().wraps().detail(detail);
        if matches!(landing.state.as_str(), "landing" | "combining") {
            notice = notice.leading(spinner("landing-spinner", IconSize::Nav, cx.theme().colors.text_muted));
        }
        let lead = landing.from.as_ref().map_or_else(|| "Not brought along".to_owned(), |from| format!("Left on {from}"));
        if let Some(line) = landing.stays.as_ref().and_then(|stays| stayed_line("landing-stays", &lead, stays, cx)) {
            notice = notice.below(line);
        }
        notice.trailing(self.actions(landing, acting, false))
    }

    /// Two at most, as its computer orders them: the first is the one to press, unless what changed
    /// can be looked at, and the way back beside that is quiet.
    fn actions(&self, landing: &Landing, acting: Option<&str>, quiet: bool) -> AnyElement {
        let show = self.show_changes.clone().filter(|_| !quiet && landing.state == "landed" && landing.files > 0 && landing.actions.len() < ACTIONS);
        let first = !quiet && show.is_none();
        let mut all: Vec<Button> = landing.actions.iter().take(ACTIONS).enumerate().map(|(at, action)| {
            let (place, client, id) = (self.place.clone(), self.client.clone(), action.id.clone());
            let button = Button::new(SharedString::from(format!("landing-{}", action.id)), action.label.clone()).size(ButtonSize::Small).loading(acting == Some(action.id.as_str())).disabled(acting.is_some());
            let button = if first && at == 0 { button.outlined() } else { button.ghost() };
            button.on_click(move |_, _, cx| place.update(cx, |place, cx| place.act_on_landing(&id, client.clone(), cx)))
        }).collect();
        // (The one to press is at the end, as everywhere.)
        all.reverse();
        if let Some(show) = show {
            all.push(Button::new("landing-review", "Review Changes").outlined().size(ButtonSize::Small).on_click(move |_, window, cx| show(window, cx)));
        }
        buttons(all)
    }
}

/// Its words, and what's over them (what isn't known yet is left out of either).
fn said(landing: &Landing) -> (String, Option<String>) {
    match &landing.title {
        Some(title) if landing.words.is_empty() => (title.clone(), None),
        title => (landing.words.clone(), title.clone()),
    }
}

fn tone(state: &str) -> Tone {
    match state {
        "landed" => Tone::Success,
        "waits" => Tone::Warning,
        _ => Tone::Info,
    }
}

/// How the check goes that comes before anything leaves.
struct Check {
    /// It takes long enough to say so.
    slow: bool,
    canceling: bool,
    /// Its computer's words for it.
    words: Option<String>,
}

impl Check {
    fn words(&self, choice: &Choice) -> String {
        self.words.clone().unwrap_or_else(|| format!("Checking {}…", choice.place().name))
    }
}

/// Before it leaves: what stops, and what else could go. Answered, it stands as it is while that
/// computer is asked whether it can take it (`check`).
fn question(moves: &Entity<MovesView>, target: &Target, choice: &Choice, check: Option<Check>, cx: &App) -> Notice {
    let place = choice.place();
    let (title, label) = match &place.confirm {
        Some(confirm) => (confirm.title.clone(), confirm.label.clone()),
        None => (format!("Take this session to {}?", place.name), "Take Along".to_owned()),
    };
    let title = check.as_ref().filter(|check| check.slow).map_or(title, |check| check.words(choice));
    let stops = stops(&choice.stops().collect::<Vec<_>>());
    let words = if choice.ticks.changed { Some("The settings files changed. Choose again whether they go.".to_owned()) } else { choice.project().and_then(|project| project.words.clone()) };
    let detail = [words, stops].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let mut notice = Notice::inline("trip-ask", Tone::Info, title).callout().wraps().detail(detail);
    notice = match check {
        Some(_) => notice.leading(spinner("trip-checking", IconSize::Nav, cx.theme().colors.text_muted)),
        None => notice.icon(crate::computers::icon_of(moves.read(cx).nearest(), Some(&place.key))),
    };
    if let Some(boxes) = boxes(moves, target, choice, check.is_some(), cx) {
        notice = notice.below(boxes);
    }
    let canceling = check.as_ref().is_some_and(|check| check.canceling);
    let (of, to) = (moves.clone(), target.clone());
    notice.trailing(buttons([
        never_mind("Cancel", canceling, moves, target),
        Button::new("trip-go", label).primary().size(ButtonSize::Small).loading(check.is_some()).disabled(check.is_some()).on_click(move |_, _, cx| of.update(cx, |moves, cx| moves.answer(&to, true, cx))),
    ]))
}

/// What goes along, each with its box; none where there's nothing to tick.
fn boxes(moves: &Entity<MovesView>, target: &Target, choice: &Choice, fixed: bool, cx: &App) -> Option<AnyElement> {
    if !choice.has_ticks() {
        return None;
    }
    let project = choice.project()?;
    let working: Vec<&Beside> = choice.working().collect();
    let mut boxes = div().flex().flex_col().gap(space::S2).pt(space::S0_5);
    if !working.is_empty() {
        let (moves, target) = (moves.clone(), target.clone());
        let check = Checkbox::new("trip-others", choice.ticks.others).disabled(fixed).label(others(&working, &project.name, choice.place().home)).on_change(move |on, _, cx| {
            moves.update(cx, |moves, cx| moves.tick(&target, |ticks| ticks.others = on, cx));
        });
        boxes = boxes.child(div().w_full().min_w_0().flex().flex_col().gap(px(1.)).child(check).children(names(&working, cx)));
    }
    if let Some(env) = &project.env {
        let (moves, target) = (moves.clone(), target.clone());
        let (label, all) = env_files(&env.files);
        let check = Checkbox::new("trip-env", choice.ticks.env).disabled(fixed).label(format!("Also copy {label}")).on_change(move |on, _, cx| {
            moves.update(cx, |moves, cx| moves.tick(&target, |ticks| ticks.env = on, cx));
        });
        // (A yes is for these files and no others, so every one is said.)
        let all = all.map(|all| div().debug_selector(|| "trip-env-names".into()).w_full().min_w_0().pl(UNDER_LABEL).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(all));
        boxes = boxes.child(div().w_full().min_w_0().flex().flex_col().gap(px(1.)).child(check).children(all));
    }
    Some(boxes.into_any_element())
}

/// A bot's sessions, in its own confirm: one box for those that can go, counted out of them all,
/// with what can't go and why under it, and one box for their settings files once it's ticked.
pub(crate) fn companions(moves: &Entity<MovesView>, choice: &Choice, fixed: bool, cx: &App) -> Option<AnyElement> {
    let muted = cx.theme().colors.text_muted;
    let line = |id: &'static str, words: String| div().debug_selector(move || id.into()).w_full().min_w_0().text_ui(TypeSize::Small).text_color(muted).child(words);
    let changed = choice.ticks.changed;
    let Some(all) = choice.companions() else {
        return changed.then(|| line("move-sessions-changed", "Its sessions changed. There are none to take now.".into()).into_any_element());
    };
    let any = all.can_go() > 0;
    let on = choice.ticks.sessions && any;
    let tick = |id: &'static str, on: bool, change: fn(&mut crate::moves::Ticks, bool)| {
        let (moves, target) = (moves.clone(), choice.target().clone());
        Checkbox::new(id, on).disabled(fixed || !any).on_change(move |on, _, cx| moves.update(cx, |moves, cx| moves.tick(&target, |ticks| change(ticks, on), cx)))
    };
    let under = |id: &'static str| div().debug_selector(move || id.into()).w_full().min_w_0().pl(UNDER_LABEL).flex().flex_col().text_ui(TypeSize::Small).text_color(muted);
    let sessions = tick("move-sessions", on, |ticks, on| ticks.sessions = on).label(its_sessions(all));
    let stays = (all.staying_count > 0).then(|| {
        let (shown, rest) = staying(all);
        // (Each why in full where it's cut.)
        let row = |at: usize, words: String| {
            let whole = SharedString::from(words.clone());
            div().id(("move-staying", at)).w_full().min_w_0().line_clamp(2).child(words).tooltip(move |_, cx| Tooltip::label(whole.clone()).build(cx))
        };
        under("move-staying").children(shown.into_iter().enumerate().map(|(at, words)| row(at, words))).children(rest.map(|rest| div().child(rest)))
    });
    let mut boxes = div().flex().flex_col().gap(space::S2)
        .children(changed.then(|| line("move-sessions-changed", "Its sessions changed. Look again before it moves.".into())))
        .child(div().w_full().min_w_0().flex().flex_col().gap(px(1.)).child(sessions).children(stays));
    if on && !all.settings.is_empty() {
        let (label, names) = their_files(&all.settings);
        let check = tick("move-settings", choice.ticks.env, |ticks, on| ticks.env = on).label(format!("Also copy {label}"));
        let names = names.map(|names| under("move-settings-names").child(names));
        boxes = boxes.child(div().w_full().min_w_0().flex().flex_col().gap(px(1.)).child(check).children(names));
    }
    Some(boxes.into_any_element())
}

/// `Also take its session`, `Also take its 3 sessions`, `Also take 2 of its 3 sessions`
fn its_sessions(all: &Companions) -> String {
    match (all.can_go(), all.count) {
        (_, 1) => "Also take its session".into(),
        (go, count) if go > 0 && go < count => format!("Also take {go} of its {count} sessions"),
        (_, count) => format!("Also take its {count} sessions"),
    }
}

/// `“Invoices” stays. A command is running.`, a line each, and how many more.
fn staying(all: &Companions) -> (Vec<String>, Option<String>) {
    // (One more line would only say "and 1 more".)
    let shown = if all.staying_count <= NAMES + 1 { all.staying.len() } else { NAMES.min(all.staying.len()) };
    let rest = all.staying_count.saturating_sub(shown);
    let lines = all.staying[..shown].iter().map(|one| format!("“{}” stays. {}", one.title, one.why)).collect();
    let rest = match (rest, shown) {
        (0, _) => None,
        (1, 0) => Some("1 stays.".into()),
        (rest, 0) => Some(format!("{rest} stay.")),
        (1, _) => Some("1 more stays.".into()),
        (rest, _) => Some(format!("{rest} more stay.")),
    };
    (lines, rest)
}

/// `.env`, `.env from 2 sessions`, or how many there are and, apart, which: one yes for them all.
fn their_files(of: &[TheirFiles]) -> (String, Option<String>) {
    let mut names: Vec<String> = Vec::new();
    for file in of.iter().flat_map(|of| &of.files) {
        if !names.contains(file) {
            names.push(file.clone());
        }
    }
    let (label, all) = env_files(&names);
    (if of.len() > 1 { format!("{label} from {} sessions", of.len()) } else { label }, all)
}

/// The session stays: Cancel, or Dismiss once it's said why.
fn never_mind(label: &'static str, busy: bool, moves: &Entity<MovesView>, target: &Target) -> Button {
    let (moves, target) = (moves.clone(), target.clone());
    Button::new("trip-no", label).ghost().size(ButtonSize::Small).loading(busy).disabled(busy).on_click(move |_: &ClickEvent, _, cx| moves.update(cx, |moves, cx| moves.call_off(&target, cx)))
}

/// The same check where nothing was asked before it.
fn checking(moves: &Entity<MovesView>, target: &Target, choice: &Choice, check: Check, cx: &App) -> Notice {
    Notice::inline("trip-going", Tone::Info, check.words(choice)).callout().wraps()
        .leading(spinner("trip-checking", IconSize::Nav, cx.theme().colors.text_muted))
        .trailing(never_mind("Cancel", check.canceling, moves, target))
}

/// Its agent is being signed in to there, and the plans were put away: it goes on by itself.
fn signing_in(moves: &Entity<MovesView>, target: &Target, choice: &Choice, account: &str, asks: Option<SharedString>, cx: &App) -> Notice {
    let place = choice.place();
    let goes = if place.home { "The session comes home once that’s done." } else { "The session goes along once that’s done." };
    let detail = asks.map(|asks| format!("{}.", asks.trim_end_matches(['.', '…']))).into_iter().chain([goes.to_owned()]).collect::<Vec<_>>().join(" ");
    let (of, to) = (moves.clone(), target.clone());
    Notice::inline("trip-signs-in", Tone::Info, format!("Signing in to {account} on {}…", place.name)).callout().wraps().detail(detail)
        .leading(spinner("trip-spinner", IconSize::Nav, cx.theme().colors.text_muted))
        .trailing(buttons([
            never_mind("Cancel", false, moves, target),
            Button::new("trip-sign-in", "Continue").outlined().size(ButtonSize::Small).on_click(move |_, _, cx| of.update(cx, |moves, cx| moves.show_sign_in(&to, cx))),
        ]))
}

fn under_way(moves: &Entity<MovesView>, target: &Target, moving: Option<&Moving>, canceling: bool, client: &BoxClient, cx: &App) -> Notice {
    let words = moving.and_then(|moving| moving.progress.clone());
    // (Its computer says what to do meanwhile; until it has, only that it's starting.)
    let title = moving.and_then(|moving| moving.title.clone());
    let (title, detail) = match title {
        Some(title) => (title, words),
        None => (words.unwrap_or_else(|| "Getting ready…".into()), None),
    };
    let mut notice = Notice::inline("trip-going", Tone::Info, title).callout().wraps().leading(spinner("trip-spinner", IconSize::Nav, cx.theme().colors.text_muted)).detail_opt(detail);
    if let Some(fraction) = moving.and_then(Moving::fraction) {
        notice = notice.below(div().pt(px(2.)).child(Meter::new(fraction).thin()));
    }
    if moving.is_some_and(Moving::can_cancel) {
        let (moves, target, client) = (moves.clone(), target.clone(), client.clone());
        notice = notice.trailing(Button::new("trip-cancel", "Cancel").ghost().size(ButtonSize::Small).loading(canceling).disabled(canceling).on_click(move |_, _, cx| {
            moves.update(cx, |moves, cx| moves.cancel(&target, client.clone(), cx));
        }));
    }
    notice
}

fn ending(moves: &Entity<MovesView>, target: &Target, ended: &Ended, retrying: bool, cx: &App) -> Notice {
    let (moves, target) = (moves.clone(), target.clone());
    match ended {
        Ended::Done { title, message, note, stays, .. } => {
            let (title, message) = match title {
                Some(title) => (title, Some(message)),
                None => (message, None),
            };
            let detail = [message, note.as_ref()].into_iter().flatten().cloned().collect::<Vec<_>>().join(" ");
            let notice = Notice::inline("trip-there", Tone::Success, title.clone()).callout().wraps().detail(detail);
            match stays.as_ref().and_then(|stays| stayed_line("trip-stays", "Not taken along", stays, cx)) {
                Some(line) => notice.below(line),
                None => notice,
            }
        }
        Ended::Tracking { message, .. } => Notice::inline("trip-unknown", Tone::Warning, "Couldn’t check how far it is").callout().wraps().detail(*message).trailing(
            Button::new("trip-dismiss", "Dismiss").ghost().size(ButtonSize::Small).on_click(move |_, _, cx| moves.update(cx, |moves, cx| moves.dismiss_trip(&target, cx))),
        ),
        // (Why, in its computer's words, with what was chosen still there to change; another
        // computer is one press away in Runs on.)
        Ended::Failed { title, message, choice, who } => {
            let mut notice = Notice::inline("trip-failed", Tone::Warning, title.clone().unwrap_or_else(|| "The session is still here".into())).callout().wraps().detail(message.clone());
            if let Some(boxes) = boxes(&moves, &target, choice, retrying, cx) {
                notice = notice.below(boxes);
            }
            let (of, to) = (moves.clone(), target.clone());
            let again = Button::new("trip-again", "Try Again").size(ButtonSize::Small).loading(retrying).disabled(retrying).on_click(move |_, window, cx| of.update(cx, |moves, cx| moves.retry_trip(&to, window, cx)));
            let without = who.as_ref().filter(|_| choice.ticks.others || choice.place().home).map(|_| {
                let (moves, target) = (moves.clone(), target.clone());
                Button::new("trip-without", "Go Without It").outlined().size(ButtonSize::Small).disabled(retrying).on_click(move |_, _, cx| moves.update(cx, |moves, cx| moves.go_without(&target, cx)))
            });
            let again = if without.is_some() { again.ghost() } else { again.outlined() };
            notice.trailing(buttons([never_mind("Dismiss", false, &moves, &target), again].into_iter().chain(without)))
        }
    }
}

fn buttons(all: impl IntoIterator<Item = Button>) -> AnyElement {
    div().flex().flex_none().items_center().gap(space::S1).children(all).into_any_element()
}

/// `Also take “Dark mode”`, `Also take the 2 other sessions working in Website`.
fn others(working: &[&Beside], project: &str, home: bool) -> String {
    let verb = if home { "bring" } else { "take" };
    match working {
        [one] => format!("Also {verb} “{}”", one.title),
        _ => format!("Also {verb} the {} other sessions working in {project}", working.len()),
    }
}

/// Which they are, a line each, where their checkbox only counts them.
fn names(working: &[&Beside], cx: &App) -> Option<AnyElement> {
    if working.len() < 2 {
        return None;
    }
    // (One more line would only say "and 1 more".)
    let shown = if working.len() <= NAMES + 1 { working.len() } else { NAMES };
    let rest = &working[shown..];
    let more = (!rest.is_empty()).then(|| {
        let all = SharedString::from(rest.iter().map(|other| other.title.as_str()).collect::<Vec<_>>().join("\n"));
        div().id("trip-more-names").debug_selector(|| "trip-more-names".into()).child(format!("and {} more", rest.len())).tooltip(move |_, cx| Tooltip::label(all.clone()).build(cx))
    });
    Some(
        div().debug_selector(|| "trip-names".into()).w_full().min_w_0().pl(UNDER_LABEL).flex().flex_col().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted)
            .children(working[..shown].iter().map(|other| div().w_full().min_w_0().truncate().child(other.title.clone())))
            .children(more)
            .into_any_element(),
    )
}

/// `Not taken along: .env, assets/latest, vendor/theme and 3 more`, `Left on Sandbox: assets/latest`
fn stayed(lead: &str, stays: &Stays) -> Option<String> {
    let count = stays.count.max(stays.files.len());
    let shown = if count <= NAMES + 1 && stays.files.len() == count { count } else { NAMES.min(stays.files.len()) };
    let (files, rest) = (&stays.files[..shown], count - shown);
    Some(match (files, rest) {
        ([], 0) => return None,
        ([], 1) => format!("{lead}: 1 file"),
        ([], rest) => format!("{lead}: {rest} files"),
        ([one], 0) => format!("{lead}: {one}"),
        ([before @ .., last], 0) => format!("{lead}: {} and {last}", before.join(", ")),
        (files, rest) => format!("{lead}: {} and {rest} more", files.join(", ")),
    })
}

/// That, quietly under what's said; every name it was told, where the line leaves some out.
fn stayed_line(id: &'static str, lead: &str, stays: &Stays, cx: &App) -> Option<AnyElement> {
    let words = stayed(lead, stays)?;
    let left_out = stays.count.saturating_sub(stays.files.len());
    let all = (stays.files.len() > NAMES + 1).then(|| {
        let more = (left_out > 0).then(|| format!("and {left_out} more"));
        SharedString::from(stays.files.iter().cloned().chain(more).collect::<Vec<_>>().join("\n"))
    });
    Some(
        div().id(id).debug_selector(move || id.into()).w_full().min_w_0().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(words)
            .when_some(all, |line, all| line.tooltip(move |_, cx| Tooltip::label(all.clone()).build(cx)))
            .into_any_element(),
    )
}

/// `.env`, `.env and .env.local`, or how many there are and, apart, which: a yes is for each of them.
fn env_files(files: &[String]) -> (String, Option<String>) {
    match files {
        [] => ("its settings files".into(), None),
        [one] => (one.clone(), None),
        [one, two] => (format!("{one} and {two}"), None),
        all => (format!("{} settings files", all.len()), Some(all.join(", "))),
    }
}

/// A command short enough to be read in a line.
fn short(command: &str) -> String {
    let line = command.lines().next().unwrap_or_default();
    match line.char_indices().nth(COMMAND) {
        Some((at, _)) => format!("{}…", line[..at].trim_end()),
        None => line.to_owned(),
    }
}

/// `“npm run dev” stops.`, `“npm run dev” and 2 more commands stop.`
fn stops(commands: &[&str]) -> Option<String> {
    match commands {
        [] => None,
        [one] => Some(format!("“{}” stops.", short(one))),
        [one, two] => Some(format!("“{}” and “{}” stop.", short(one), short(two))),
        [one, rest @ ..] => Some(format!("“{}” and {} more commands stop.", short(one), rest.len())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_checkbox_says_who_else_goes() {
        let other = |title: &str| Beside { id: title.into(), title: title.into(), working: true };
        let (dark, blog) = (other("Dark mode for the settings page"), other("Move the blog"));
        assert_eq!(others(&[&dark], "Website", false), "Also take “Dark mode for the settings page”");
        assert_eq!(others(&[&dark, &blog], "Website", false), "Also take the 2 other sessions working in Website");
        assert_eq!(others(&[&dark, &blog], "Website", true), "Also bring the 2 other sessions working in Website");
    }

    #[test]
    fn a_bots_sessions_are_one_tick_and_those_that_stay_a_line_each() {
        let label = |count: usize, staying_count: usize| its_sessions(&Companions { count, staying_count, ..Default::default() });
        assert_eq!((label(1, 0), label(3, 0)), ("Also take its session".to_owned(), "Also take its 3 sessions".to_owned()));
        assert_eq!((label(3, 1), label(9, 8)), ("Also take 2 of its 3 sessions".to_owned(), "Also take 1 of its 9 sessions".to_owned()), "it counts what goes");
        assert_eq!((label(1, 1), label(3, 3)), ("Also take its session".to_owned(), "Also take its 3 sessions".to_owned()), "none can: the box can't be ticked");
        let stay = |named: usize, count: usize| {
            let staying = (0..named).map(|n| kuvo_box::moves::Staying { id: format!("ses_{n}"), title: format!("Work {n}"), why: "A command is running.".into() }).collect();
            super::staying(&Companions { count, staying_count: count, staying, ..Default::default() })
        };
        assert_eq!(stay(1, 1), (vec!["“Work 0” stays. A command is running.".to_owned()], None));
        assert_eq!((stay(4, 4).0.len(), stay(4, 4).1), (4, None));
        assert_eq!((stay(5, 9).0.len(), stay(5, 9).1), (3, Some("6 more stay.".into())));
        assert_eq!(stay(0, 2), (Vec::new(), Some("2 stay.".into())));
    }

    #[test]
    fn a_bots_sessions_settings_files_are_one_yes_that_names_them_all() {
        let of = |id: &str, files: &[&str]| TheirFiles { id: id.into(), title: id.into(), files: files.iter().map(|file| (*file).to_owned()).collect() };
        assert_eq!(their_files(&[of("a", &[".env"])]), (".env".into(), None));
        assert_eq!(their_files(&[of("a", &[".env"]), of("b", &[".env"])]), (".env from 2 sessions".into(), None));
        assert_eq!(their_files(&[of("a", &[".env", ".env.local"]), of("b", &["api/.env"])]), ("3 settings files from 2 sessions".into(), Some(".env, .env.local, api/.env".into())));
    }

    #[test]
    fn every_settings_file_is_named_before_a_yes() {
        let said = |files: &[&str]| env_files(&files.iter().map(|file| (*file).to_owned()).collect::<Vec<_>>());
        assert_eq!(said(&[".env"]), (".env".into(), None));
        assert_eq!(said(&[".env", ".env.local"]), (".env and .env.local".into(), None));
        assert_eq!(said(&[".env", ".env.local", "api/.env"]), ("3 settings files".into(), Some(".env, .env.local, api/.env".into())));
    }

    #[test]
    fn what_stayed_is_named_briefly_and_only_where_something_did() {
        let said = |files: &[&str], count| stayed("Not taken along", &Stays { files: files.iter().map(|file| (*file).to_owned()).collect(), count });
        assert_eq!(said(&[], 0), None);
        assert_eq!(said(&[".env"], 1).unwrap(), "Not taken along: .env");
        assert_eq!(said(&[".env", "a", "b", "c"], 4).unwrap(), "Not taken along: .env, a, b and c");
        assert_eq!(said(&[".env", "a", "b", "c", "d"], 24).unwrap(), "Not taken along: .env, a, b and 21 more");
        assert_eq!(said(&[".env"], 0).unwrap(), "Not taken along: .env", "a count left out");
        assert_eq!(stayed("Left on Sandbox", &Stays { files: vec!["assets/latest".into()], count: 4 }).unwrap(), "Left on Sandbox: assets/latest and 3 more");
    }
}
