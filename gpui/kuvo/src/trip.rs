//! A project's session going to another of your computers and home again, said in one card over its
//! message box: what's asked before it leaves, how far it is, and how it ended. The computers decide
//! and word it (`kuvo/moves`); what's under way is [`MovesView`]'s, so the card stays as the
//! conversation is read from the computer it went to.

use std::rc::Rc;

use gpui::{AnyElement, App, ClickEvent, Entity, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::moves::{Beside, Moving, Stays, Target};
use kuvo_box::project_place::Landing;
use kuvo_ui::menu::Tooltip;
use kuvo_ui::small::{Checkbox, spinner};
use kuvo_ui::theme::space;
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconName, IconSize, Meter, Notice, Said, StyledType as _, Tone, TypeSize};

use crate::moves::{Asking, MovesView, Notice as Ended};
use crate::project_place::ProjectPlace;

/// Where a checkbox's words start: its box, then the room before them.
const UNDER_LABEL: gpui::Pixels = px(24.);

/// How much of a command is said.
const COMMAND: usize = 48;

/// How many sessions or files are named before the rest are counted.
const NAMES: usize = 3;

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
        let notice = if let Some(asking) = view.asking(target) {
            question(self.moves, target, asking, cx)
        } else if let Some(ended) = ended.filter(|ended| !matches!(ended, Ended::Done { .. })) {
            ending(self.moves, target, ended, view.is_retrying(), cx)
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
        Some(Said::new("landing", tone(&landing.state), landing.words.clone()).trailing(self.actions(landing, place.acting(), true)))
    }

    /// The files at home: on their way into the folder, there, or taken out again.
    fn landed(&self, landing: &Landing, acting: Option<&str>, cx: &App) -> Notice {
        let (title, detail) = match &landing.title {
            Some(title) => (title.clone(), Some(landing.words.clone())),
            None => (landing.words.clone(), None),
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

    fn actions(&self, landing: &Landing, acting: Option<&str>, quiet: bool) -> AnyElement {
        let mut all: Vec<Button> = landing.actions.iter().map(|action| {
            let (place, client, id) = (self.place.clone(), self.client.clone(), action.id.clone());
            let button = Button::new(SharedString::from(format!("landing-{}", action.id)), action.label.clone()).size(ButtonSize::Small).loading(acting == Some(action.id.as_str())).disabled(acting.is_some());
            // (What needs the person is the thing to press; a way back is there if it's wanted.)
            let button = if action.id == "retry" { button.outlined() } else { button.ghost() };
            button.on_click(move |_, _, cx| place.update(cx, |place, cx| place.act_on_landing(&id, client.clone(), cx)))
        }).collect();
        if let Some(show) = self.show_changes.clone().filter(|_| !quiet && landing.state == "landed" && landing.files > 0) {
            all.push(Button::new("landing-review", "Review Changes").outlined().size(ButtonSize::Small).on_click(move |_, window, cx| show(window, cx)));
        }
        buttons(all)
    }
}

fn tone(state: &str) -> Tone {
    match state {
        "landed" => Tone::Success,
        "waits" => Tone::Warning,
        _ => Tone::Info,
    }
}

/// Before it leaves: what stops, and what else could go.
fn question(moves: &Entity<MovesView>, target: &Target, asking: &Asking, cx: &App) -> Notice {
    let (place, project) = (asking.place(), asking.project());
    let (title, label) = match &place.confirm {
        Some(confirm) => (confirm.title.clone(), confirm.label.clone()),
        None => (format!("Take this session to {}?", place.name), "Take Along".to_owned()),
    };
    let working: Vec<&Beside> = project.sessions.iter().filter(|other| other.working).collect();
    let mut boxes = div().flex().flex_col().gap(space::S2).pt(space::S0_5);
    if !working.is_empty() {
        let (moves, target) = (moves.clone(), target.clone());
        let check = Checkbox::new("trip-others", asking.others).label(others(&working, &project.name, place.home)).on_change(move |on, _, cx| {
            moves.update(cx, |moves, cx| moves.tick(&target, |asking| asking.others = on, cx));
        });
        boxes = boxes.child(div().w_full().min_w_0().flex().flex_col().gap(px(1.)).child(check).children(names(&working, cx)));
    }
    if let Some(env) = &project.env {
        let (moves, target) = (moves.clone(), target.clone());
        boxes = boxes.child(Checkbox::new("trip-env", asking.env).label(format!("Also copy {}", env_files(&env.files))).on_change(move |on, _, cx| {
            moves.update(cx, |moves, cx| moves.tick(&target, |asking| asking.env = on, cx));
        }));
    }
    let stops = stops(&asking.stops().collect::<Vec<_>>());
    let detail = [project.words.clone(), stops].into_iter().flatten().collect::<Vec<_>>().join(" ");
    let answer = |goes: bool| {
        let (moves, target) = (moves.clone(), target.clone());
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| moves.update(cx, |moves, cx| moves.answer(&target, goes, cx))
    };
    let mut notice = Notice::inline("trip-ask", Tone::Info, title).icon(IconName::Computer).callout().wraps().detail(detail);
    if !working.is_empty() || project.env.is_some() {
        notice = notice.below(boxes);
    }
    notice.trailing(buttons([
        Button::new("trip-no", "Cancel").ghost().size(ButtonSize::Small).on_click(answer(false)),
        Button::new("trip-go", label).primary().size(ButtonSize::Small).on_click(answer(true)),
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
        Ended::Failed { title, message, .. } => Notice::inline("trip-failed", Tone::Warning, title.clone().unwrap_or_else(|| "The session is still here".into())).callout().wraps().detail(message.clone()).trailing(
            Button::new("trip-again", "Try Again").outlined().size(ButtonSize::Small).loading(retrying).disabled(retrying).on_click(move |_, window, cx| {
                moves.update(cx, |moves, cx| moves.retry_trip(&target, window, cx));
            }),
        ),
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

/// `.env`, `.env and .env.local`, `.env and 3 more files`.
fn env_files(files: &[String]) -> String {
    match files {
        [] => ".env files".into(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, rest @ ..] => format!("{one} and {} more files", rest.len()),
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
