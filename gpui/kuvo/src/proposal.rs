//! What agents propose, as a conversation shows it: the parts its card and its record share, and
//! the record, which stands where the answer came. The card itself is [`crate::ask_card`]'s.

use std::{collections::HashMap, collections::HashSet, rc::Rc};

use gpui::{AnyElement, App, InteractiveElement as _, IntoElement, ParentElement, SharedString, Styled, Window, div, px};
use kuvo_box::{asks::{ProposalRecord, Proposed, ProposedStyle, TakesBack}, bots::First};
use kuvo_ui::{
    ask::LEAD, ActiveTheme as _, AskFrame, AskLead, Button, ButtonSize, ChangedLine, FactIcon, IconName, Tone, WayBack,
    output::{DiffView, FOLDED, parse_patch},
    theme::space,
};

type Press = Rc<dyn Fn(&mut Window, &mut App)>;

/// The icon for what one is about.
pub(crate) fn icon(kind: &str) -> IconName {
    match kind {
        "setting" | "macPermission" | "macPermissionLater" => IconName::Settings,
        "bot" => IconName::Bot,
        "skill" => IconName::Library,
        "service" => IconName::Grid,
        "delete" => IconName::Trash,
        "project" => IconName::Folder,
        "move" => IconName::Computer,
        "report" => IconName::Send,
        "reset" => IconName::Refresh,
        "vault" => IconName::Lock,
        "question" => IconName::Question,
        "split" => IconName::Bots,
        _ => IconName::Pencil,
    }
}

/// The mark of one fact on a card: what it's about ("time"), or whose model it uses
/// ("model:claude-code").
pub(crate) fn fact_icon(fact: &str) -> FactIcon {
    let (about, which) = fact.split_once(':').unwrap_or((fact, ""));
    match about {
        "time" => IconName::Clock.into(),
        "model" => FactIcon::agent(which).unwrap_or_else(|| IconName::Bot.into()),
        "computer" => IconName::Computer.into(),
        "project" => IconName::Folder.into(),
        "personality" => IconName::Bot.into(),
        _ => IconName::Info.into(),
    }
}

/// How the lines a change shows are drawn.
pub(crate) struct Lines {
    pub id: SharedString,
    /// Whether it says which text it is: one of several.
    pub titled: bool,
    /// The same of a text with its headings and lists ([`says_which`]).
    pub labelled: bool,
    pub whole: bool,
    pub toggle: Press,
}

/// Whether the long text at `at` says which it is: another stands over it, or it's one of two (a
/// bot's new job and its old one). A bot's only job needs no label.
pub(crate) fn says_which(all: &[&Proposed], at: usize) -> bool {
    all[..at].iter().any(|change| change.style != ProposedStyle::Title && change.fact.is_none())
        || all.iter().filter(|change| change.style == ProposedStyle::Markdown).count() > 1
}

/// Whether `change` is what another on its card takes the place of: it's drawn quiet.
pub(crate) fn replaced(change: &Proposed) -> bool {
    change.key == "was"
}

/// `card` with what `change` sets, to read.
pub(crate) fn part(card: AskFrame, change: &Proposed, lines: Lines, cx: &App) -> AskFrame {
    if let Some(patch) = change.patch.as_ref().filter(|_| change.style == ProposedStyle::Diff) {
        let toggle = lines.toggle;
        let mut diff = DiffView::new(lines.id, Rc::new(parse_patch(patch))).flush().prose().whole(lines.whole).on_toggle(move |window, cx| toggle(window, cx));
        if lines.titled {
            diff = diff.title(change.title.clone());
        }
        return card.band(diff);
    }
    let now = change.now.clone().unwrap_or_default();
    match change.style {
        ProposedStyle::Title => card,
        ProposedStyle::Line => {
            let c = &cx.theme().colors;
            let was = change.was.clone().map(|was| div().text_color(c.text_muted).child(format!("{was} →")));
            card.labelled(change.title.clone(), div().flex().flex_wrap().gap(space::S1).children(was).child(div().min_w_0().child(now)))
        }
        ProposedStyle::Markdown => {
            let id = SharedString::from(format!("{}-text", lines.id));
            let (labelled, quiet) = (lines.labelled, replaced(change));
            let text = folded(now, FIRST, lines, move |text| kuvo_ui::markdown::Markdown::new(id, &text).quiet(quiet).into_any_element());
            if labelled { card.labelled(change.title.clone(), text) } else { card.text(text) }
        }
        _ => card.labelled(change.title.clone(), folded(now, FOLDED, lines, |text| div().child(text).into_any_element())),
    }
}

/// How many lines of a text that's drawn with its headings and lists show first.
const FIRST: usize = 6;

/// `text`, its `first` lines where it's long, with a button for the rest.
fn folded(text: String, first: usize, lines: Lines, draw: impl FnOnce(String) -> AnyElement) -> AnyElement {
    let count = text.lines().count();
    // (A line or two more is no reason to fold.)
    let folds = count > first + 4;
    let shown = if folds && !lines.whole { text.lines().take(first).collect::<Vec<_>>().join("\n") } else { text };
    let button = folds.then(|| {
        let toggle = lines.toggle;
        let label = if lines.whole { "Show Less".to_owned() } else { format!("Show All {count} Lines") };
        let id = SharedString::from(format!("{}-fold", lines.id));
        let selector = id.to_string();
        div().pt(space::S1).flex().debug_selector(move || selector).child(Button::new(id, label).ghost().size(ButtonSize::Small).hanging().on_click(move |_, window, cx| toggle(window, cx)))
    });
    div().child(draw(shown)).children(button).into_any_element()
}

/// What a conversation knows of its records.
#[derive(Clone)]
pub struct Records {
    /// The proposals open again: their card shows, not what came of them before.
    pub open: Rc<HashSet<String>>,
    /// The one being opened again.
    pub opening: Option<String>,
    /// Why one couldn't be.
    pub failed: Rc<HashMap<String, String>>,
    pub again: Rc<dyn Fn(&str, &mut App)>,
    /// What was done at once and can be taken back, or offered; or what its line says since it can't.
    pub undos: Rc<HashMap<String, TakesBack>>,
    pub undo: Rc<dyn Fn(&str, bool, &mut App)>,
    /// Puts what was only offered on a card.
    pub see: Rc<dyn Fn(&str, &mut App)>,
    /// Opens what one made ("skill:release-checklist").
    pub show: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// Opens a bot's changed job in the side panel, by the change.
    pub job: Rc<dyn Fn(&str, &mut App)>,
    /// Asks again what you answered in a message, to answer it differently.
    pub change: Rc<dyn Fn(&str, &mut Window, &mut App)>,
    /// How the first work of the bots made here goes, by the bot.
    pub bots: Rc<HashMap<String, Option<First>>>,
    /// Shows a message.
    pub reveal: Rc<dyn Fn(&str, &mut App)>,
}

/// What an agent changed at once: whose it is, what it is now, and its way back for as long as
/// that would undo just this.
pub(crate) fn changed(record: &ProposalRecord, records: Option<&Records>, whole: bool, toggle: Press, cx: &App) -> AnyElement {
    let id = SharedString::from(format!("changed-{}", record.id));
    if record.job().is_some() { return changed_job(id, record, records); }
    let lead = record.look.as_ref().map_or_else(|| AskLead::from(icon(&record.kind)), |look| AskLead::face(crate::areas::bot_face(&record.id, look, LEAD)));
    let undo = records.and_then(|records| records.undos.get(&record.id)).filter(|_| !record.undone);
    if record.show.is_some() && undo.is_none() { return div().into_any_element(); }
    let past = undo.and_then(|undo| undo.past.as_ref());
    let mut card = AskFrame::new(id.clone(), lead, record.title.clone()).line(Some(past.unwrap_or(&record.words).clone()));
    let placed = |part: &str, button: Button| {
        let selector = format!("{id}-{part}");
        div().debug_selector(move || selector).child(button)
    };
    // (Lines that aren't so any more aren't shown as what it is now.)
    if past.is_none() && !record.undone {
        let all: Vec<_> = record.changes.iter().collect();
        for (at, change) in all.iter().enumerate() {
            card = part(card, change, Lines { id: format!("{id}-{}", change.key).into(), titled: all.len() > 1, labelled: says_which(&all, at), whole, toggle: toggle.clone() }, cx);
        }
    }
    let Some(records) = records else { return card.into_any_element() };
    // (Of an offer: seen on a card, or said no to, and that taken back.)
    let button = match undo {
        Some(TakesBack { past: None, .. }) => record.undo.as_ref(),
        Some(undo) => undo.undo.as_ref(),
        None => None,
    };
    let pressed = records.opening.as_deref() == Some(record.id.as_str());
    match (undo, button) {
        (Some(_), Some(words)) => {
            let (take_back, which) = (records.undo.clone(), record.id.clone());
            let offer = record.show.as_ref().filter(|_| past.is_none());
            let restore = record.show.is_some() && past.is_some();
            let take = Button::new(SharedString::from(format!("{id}-undo")), words.clone()).size(ButtonSize::Small);
            let take = if record.show.is_some() { take.ghost() } else { take.outlined() };
            card = card.end(placed("undo", take.loading(pressed && offer.is_none()).in_place().on_click(move |_, _, cx| take_back(&which, restore, cx))));
            if let Some(words) = offer {
                let (see, which) = (records.see.clone(), record.id.clone());
                card = card.end(placed("show", Button::new(SharedString::from(format!("{id}-show")), words.clone()).outlined().size(ButtonSize::Small)
                    .loading(pressed)
                    .in_place()
                    .on_click(move |_, _, cx| see(&which, cx))));
            }
        }
        (Some(_), None) => if let Some(open) = record.open.clone().filter(|open| opens(open).is_some()) {
            let show = records.show.clone();
            card = card.end(placed("open", Button::new(SharedString::from(format!("{id}-open")), "Open").ghost().size(ButtonSize::Small)
                .on_click(move |_, window, cx| show(&open, window, cx))));
        },
        _ => {}
    }
    if let Some(why) = records.failed.get(&record.id) {
        card = card.said(Some(Tone::Error), why.clone());
    }
    card.into_any_element()
}

/// A bot's changed job is one line: the job itself opens beside the chat.
fn changed_job(id: SharedString, record: &ProposalRecord, records: Option<&Records>) -> AnyElement {
    let back = match records {
        _ if record.undone => WayBack::Undone,
        Some(records) if records.undos.get(&record.id).is_some_and(|undo| undo.past.is_none()) => {
            let (undo, which) = (records.undo.clone(), record.id.clone());
            WayBack::Undo { on: Rc::new(move |_, cx| undo(&which, false, cx)), pressed: records.opening.as_deref() == Some(record.id.as_str()) }
        }
        _ => WayBack::None,
    };
    let (open, which) = (records.map(|records| records.job.clone()), record.id.clone());
    ChangedLine::new(id, record.words.clone(), record.line.clone().map(SharedString::from), back, move |_, cx| if let Some(open) = &open { open(&which, cx) })
        .failed(records.and_then(|records| records.failed.get(&record.id)).cloned().map(SharedString::from))
        .into_any_element()
}

/// What a record's Open opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opens {
    Skill(String),
    /// A project, by its folder on the conversation's computer.
    Project(String),
    /// A bot's conversation.
    Bot(String),
    /// A service's own page in Marketplace.
    Service(String),
    /// The same, at the sign-in of one computer.
    SignIn { computer: String, service: String },
    /// What Marketplace says of an address nobody has added yet.
    NewService(String),
}

/// What a record names, where this app can open it.
pub fn opens(what: &str) -> Option<Opens> {
    let (kind, which) = what.split_once(':').filter(|(_, which)| !which.is_empty())?;
    match kind {
        "skill" => Some(Opens::Skill(which.to_owned())),
        "project" => Some(Opens::Project(which.to_owned())),
        "bot" => Some(Opens::Bot(which.to_owned())),
        "service" => Some(Opens::Service(which.to_owned())),
        "sign-in" => which.split_once(':').filter(|(_, service)| !service.is_empty()).map(|(computer, service)| Opens::SignIn { computer: computer.to_owned(), service: service.to_owned() }),
        "add-service" => Some(Opens::NewService(which.to_owned())),
        _ => None,
    }
}

/// A proposal as it was answered: turned down, one line; else the card, with what came of it.
pub(crate) fn record(record: &ProposalRecord, records: Option<&Records>, whole: bool, toggle: Press, cx: &App) -> AnyElement {
    let id = SharedString::from(format!("proposed-{}", record.id));
    let lead = record.look.as_ref().map_or_else(|| AskLead::from(icon(&record.kind)), |look| AskLead::face(crate::areas::bot_face(&record.id, look, px(40.))));
    let card = AskFrame::new(id.clone(), lead, record.title.clone());
    let placed = |part: &str, button: Button| {
        let selector = format!("{id}-{part}");
        div().debug_selector(move || selector).child(button)
    };
    if let Some(again) = &record.again {
        let mut card = card.line(Some(record.words.clone()));
        if let Some(records) = records {
            let (reopen, which) = (records.again.clone(), record.id.clone());
            card = card.end(placed("again", Button::new(SharedString::from(format!("{id}-again")), again.clone()).ghost().size(ButtonSize::Small)
                .loading(records.opening.as_deref() == Some(record.id.as_str()))
                .in_place()
                .on_click(move |_, _, cx| reopen(&which, cx))));
            if let Some(why) = records.failed.get(&record.id) {
                card = card.said(Some(Tone::Error), why.clone());
            }
        }
        return card.into_any_element();
    }
    // Nothing to read or open: what came of it is all there is.
    if record.changes.is_empty() && record.rows.is_empty() && record.open.is_none() && record.line.is_none() {
        return card.line(Some(record.words.clone())).into_any_element();
    }
    let mut card = card.line(record.line.clone());
    let bands = record.changes.iter().filter(|change| change.style == ProposedStyle::Diff).count();
    let all: Vec<_> = record.changes.iter().collect();
    for (at, change) in all.iter().enumerate() {
        card = part(card, change, Lines { id: format!("{id}-{}", change.key).into(), titled: bands > 1, labelled: says_which(&all, at), whole, toggle: toggle.clone() }, cx);
    }
    // Several made together: how each of them goes, and its chat once it's listed.
    for row in &record.rows {
        let row_id = SharedString::from(format!("{id}-{}", row.id));
        let face = row.look.as_ref().map_or_else(|| AskLead::from(icon(&record.kind)).alone(cx), |look| crate::areas::bot_face(&row.id, look, LEAD));
        let bot = match (row.open.as_deref().and_then(opens), records) {
            (Some(Opens::Bot(bot)), Some(records)) => records.bots.get(&bot),
            _ => None,
        };
        let first = bot.and_then(Option::as_ref);
        let words = first.map(|first| first.result.as_ref().and_then(|result| result.lines().find(|line| !line.trim().is_empty())).unwrap_or(&first.words).to_owned())
            .or_else(|| row.failed.clone()).or_else(|| row.words.clone()).unwrap_or_default();
        let mut line = kuvo_ui::AskRow::new(row_id.clone(), face, row.title.clone(), words);
        if let Some(small) = &row.small { line = line.small(small.clone()); }
        line = line.came(if row.failed.is_some() || first.is_some_and(|first| first.state == "stopped") { Tone::Warning } else { Tone::Success });
        if let (Some(records), Some(open), Some(_)) = (records, row.open.clone(), bot) {
            let show = records.show.clone();
            line = line.end(placed(&row.id, Button::new(SharedString::from(format!("{row_id}-open")), "Open Chat").outlined().size(ButtonSize::Small)
                .on_click(move |_, window, cx| show(&open, window, cx))));
        } else if let (Some(records), Some(open)) = (records, row.open.clone().filter(|open| matches!(opens(open), Some(Opens::Skill(_))))) {
            let show = records.show.clone();
            line = line.on_press(move |window, cx| show(&open, window, cx));
        }
        card = card.row(line);
    }
    // (Each row says how it is.)
    if !record.rows.is_empty() { return card.into_any_element(); }
    // A bot's goes on: what its first work comes to shows here, and its chat opens once it's listed.
    let opened = record.open.as_deref().and_then(opens);
    let bot = match (&opened, records) {
        (Some(Opens::Bot(bot)), Some(records)) => records.bots.get(bot),
        _ => None,
    };
    match bot.and_then(Option::as_ref) {
        Some(first) => {
            if let Some(result) = &first.result {
                card = card.text(div().child(SharedString::from(result.clone())));
            }
            card = match first.state.as_str() {
                "working" => card.working(first.words.clone()),
                "stopped" => card.said(Some(Tone::Warning), first.words.clone()),
                _ => card.said(Some(Tone::Success), first.words.clone()),
            };
        }
        None if record.kind == "macPermissionLater" => card = card.said(None, record.words.clone()),
        None => card = card.said(Some(Tone::Success), record.words.clone()),
    }
    let of_bot = matches!(opened, Some(Opens::Bot(_)));
    if let (Some(records), Some(open)) = (records, record.open.clone().filter(|_| opened.is_some() && (!of_bot || bot.is_some()))) {
        let show = records.show.clone();
        let button = placed("open", Button::new(SharedString::from(format!("{id}-open")), if of_bot { "Open Chat" } else { "Open" }).outlined().size(ButtonSize::Small)
            .on_click(move |_, window, cx| show(&open, window, cx)));
        card = if of_bot { card.end(button) } else { card.action(button) };
    }
    card.into_any_element()
}
