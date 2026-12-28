//! Drawing the search: its field, the rows under their headings, and at its foot what's still
//! being looked for or couldn't be.

use gpui::{AnyElement, App, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels, SharedString, Styled as _, Window, div, px, relative};
use kuvo_ui::{
    ActiveTheme as _, AvatarFrame, Icon, IconName, IconSize, LineTone, PickerItem, PickerLine, PickerList, SearchField, StyledType as _, TypeSize, icon::Mark,
    theme::space,
};

use super::results::{Face, Row, bold};
use super::{Asked, Close, Next, Open, OpenSearch, Previous, SEARCHED_FROM, Search};
use crate::area::Area;
use crate::group_chats::avatars;
use crate::workspace::Workspace;

const WIDTH: Pixels = px(520.);
const FACE: Pixels = px(24.);
/// How far under the window's top it opens, and the most its list takes.
const TOP: Pixels = px(56.);
const LIST: Pixels = px(410.);

/// A quiet line at its foot.
pub(super) struct Note {
    id: &'static str,
    pub words: String,
    tone: LineTone,
    icon: IconName,
    again: bool,
}

impl Workspace {
    pub(in crate::workspace) fn render_quick_search(&mut self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.follow_lists(cx);
        let search = self.quick_search.as_ref()?;
        let rows = search.results.rows();
        let on_again = search.on_again();
        let highlighted = rows.iter().position(|row| Some(row.key()) == search.selected).or_else(|| rows.iter().position(Row::is_walked).filter(|_| !on_again));
        let mut heading = None;
        let items: Vec<PickerItem> = rows
            .iter()
            .enumerate()
            .map(|(ix, row)| {
                let item = self.search_row(search, row, highlighted == Some(ix), cx);
                let first = heading.replace(row.heading()) != Some(row.heading());
                if first { item.header(row.heading().title()) } else { item }
            })
            .collect();
        let empty = items.is_empty();
        let looking = search.named == Asked::Waiting || search.said == Asked::Waiting;
        let room = window.viewport_size().height - TOP - kuvo_ui::theme::scaled(px(48. + 64.));
        let mut picker = PickerList::new("search")
            .roomy()
            .spoken("Results")
            .key_context(super::CONTEXT)
            .w(WIDTH)
            .max_w(relative(0.96))
            .max_height(LIST.min(room.max(px(120.))))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|this, _: &Next, _, cx| this.move_quick_search(1, cx)))
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.move_quick_search(-1, cx)))
            .on_action(cx.listener(|this, _: &Open, window, cx| this.open_highlighted(window, cx)))
            .on_action(cx.listener(|this, _: &Close, window, cx| this.close_quick_search(window, cx)))
            // (The keys that opened it put it away.)
            .on_action(cx.listener(|this, _: &OpenSearch, window, cx| this.close_quick_search(window, cx)))
            .search(SearchField::new("search-field", &search.field).roomy().busy((looking || search.reads_on()) && !search.query.is_empty()))
            .items(items)
            .highlighted(highlighted)
            .track_scroll(&search.scroll);
        if empty && !search.query.is_empty() && !looking && self.names_read(cx) {
            let (title, line) = self.nothing_found(search, cx);
            let c = &cx.theme().colors;
            picker = picker.nothing(
                div()
                    .debug_selector(|| "search-nothing".into())
                    .px(space::S2)
                    .pt(px(14.))
                    .pb(px(10.))
                    .text_ui(TypeSize::Small)
                    .child(div().text_color(c.text).semibold().child(title))
                    .child(div().text_color(c.text_muted).child(line)),
            );
        }
        for note in self.search_notes(search, cx) {
            let id = format!("search-{}", note.id);
            let mut line = PickerLine::new(id, note.words).note(note.icon).tone(note.tone);
            if note.again {
                line = line.walked(on_again).action("Try Again", cx.listener(|this, _, window, cx| this.search_again(window, cx)));
            }
            picker = picker.foot(line);
        }
        let close = crate::overlay::closing(cx, |this: &mut Self, window, cx| this.close_quick_search(window, cx));
        Some(crate::overlay::over_window(
            "search",
            crate::overlay::backdrop("search-overlay", close, cx).flex().justify_center().items_start().pt(TOP).child(div().track_focus(&search.focus).child(picker)),
        ))
    }

    fn search_row(&self, search: &Search, row: &Row<'_>, highlighted: bool, cx: &Context<Self>) -> PickerItem {
        let key = row.key();
        let id = SharedString::from(format!("search-{key}"));
        let item = match row {
            Row::Hit(_, hit) => {
                let found = |words: &str| bold(words, &search.query);
                let (opens, title) = (hit.opens.clone(), hit.title.clone());
                let mut item = PickerItem::new(id, hit.title.clone())
                    .leading(self.search_face(&hit.face, search, highlighted, cx))
                    .found(found(&hit.title), hit.line.as_deref().map(found).unwrap_or_default(), if hit.named { found(&hit.detail) } else { Vec::new() })
                    .on_click(cx.listener(move |this, _, window, cx| this.press_result(opens.clone(), title.clone(), window, cx)));
                if !hit.detail.is_empty() {
                    item = item.detail(hit.detail.clone());
                }
                match &hit.line {
                    Some(line) => item.line(line.clone()),
                    None => item,
                }
            }
            Row::More(heading, more) => {
                let heading = *heading;
                PickerItem::new(id, format!("Show {more} more"))
                    .leading(face_slot(Icon::new(IconName::ChevronDown).size(IconSize::Nav)))
                    .on_click(cx.listener(move |this, _, _, cx| this.show_more_results(heading, cx)))
            }
            Row::Beyond(_, more) => {
                let words = match more {
                    Some(more) => format!("And {more} more. Type more to narrow it down."),
                    None => "There may be more. Type more to narrow it down.".to_owned(),
                };
                return PickerItem::new(id, words).quiet();
            }
        };
        item.on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered && let Some(search) = &mut this.quick_search && search.selected.as_ref() != Some(&key) {
                search.selected = Some(key.clone());
                cx.notify();
            }
        }))
    }

    fn search_face(&self, face: &Face, search: &Search, highlighted: bool, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let bots = self.area_view(Area::Bots);
        match face {
            Face::Bot(id) => match bots {
                Some(view) => face_slot(view.read(cx).still_bot_avatar(id, FACE)),
                None => face_slot(Icon::new(IconName::Bot).size(IconSize::Nav)),
            },
            Face::GroupChat { id, places } => {
                // (The pointer over a row highlights it.)
                let behind = if highlighted { c.surface.blend(c.hover) } else { c.surface };
                face_slot(avatars::crew(id, places.clone(), FACE, &avatars::Behind { rest: behind, hovered: behind, group: id.clone().into() }, cx))
            }
            Face::Session(id) => match search.marks.get(id).and_then(|agent| crate::work_bars::session_mark(agent.as_deref()?)) {
                Some((service, path, color)) => face_slot(
                    AvatarFrame::new(px(20.)).selector(format!("search-mark-{id}-{service}")).child(Mark::new(path).size(px(11.)).color(color.unwrap_or(c.text))),
                ),
                None => face_slot(Icon::new(IconName::Message).size(IconSize::Nav)),
            },
            Face::Icon(icon) => face_slot(Icon::new(*icon).size(IconSize::Nav)),
        }
    }

    /// What it says where nothing was found: that, and where it looked (only there).
    pub(super) fn nothing_found(&self, search: &Search, cx: &App) -> (String, String) {
        let away = search.said.ready().is_some_and(|answer| !answer.away_computers.is_empty() || !answer.unavailable_computers.is_empty() || !answer.search_notes.is_empty());
        let short = search.query.chars().count() < SEARCHED_FROM;
        let whole = !away && !search.reads_on() && search.said != Asked::Failed && search.named != Asked::Failed && self.names_pending(cx).is_empty() && self.names_failed(cx).is_empty();
        let title = format!("Nothing found for “{}”{}", search.query, if whole { "" } else { " so far" });
        let mut looked = vec!["names"];
        if search.said.ready().is_some() && !search.reads_on() {
            looked.push("conversations");
        }
        looked.push("archived sessions");
        if search.named.ready().is_some() {
            looked.push("the Work Queue");
        }
        let mut line = format!("Kuvo looked in {} and Settings.", looked.join(", "));
        if short {
            line.push_str(" It looks in conversations from three characters.");
        }
        (title, line)
    }

    /// What it says at its foot, the most pressing first.
    pub(super) fn search_notes(&self, search: &Search, cx: &App) -> Vec<Note> {
        let note = |id, words: String, tone, icon| Note { id, words, tone, icon, again: false };
        let mut notes = Vec::new();
        if let Some(problem) = &search.problem {
            notes.push(note("problem", problem.clone(), LineTone::Warning, IconName::Warning));
        }
        let failed = self.names_failed(cx);
        if !failed.is_empty() {
            notes.push(note("unread", format!("Your {} couldn’t be read, so they aren’t all in here.", listed(&failed)), LineTone::Warning, IconName::Warning));
        }
        if search.named == Asked::Failed {
            // (One Try Again for both, on the last.)
            let again = search.said != Asked::Failed;
            notes.push(Note { again, ..note("queue-failed", "The Work Queue couldn’t be searched.".into(), LineTone::Warning, IconName::Warning) });
        }
        if !self.names_read(cx) {
            notes.push(note("loading", "Loading your sessions and bots…".into(), LineTone::Busy, IconName::Computer));
        }
        let pending = self.names_pending(cx);
        if !pending.is_empty() {
            notes.push(note("pending", format!("Still waiting for the sessions and bots on {}.", named(&pending)), LineTone::Plain, IconName::Computer));
        }
        let looking = || note("looking", "Looking in conversations…".into(), LineTone::Busy, IconName::Computer);
        match &search.said {
            Asked::Waiting => notes.push(looking()),
            Asked::Failed => notes.push(Note { again: true, ..note("failed", "Conversations couldn’t be searched.".into(), LineTone::Warning, IconName::Warning) }),
            Asked::Ready(answer) => {
                let mut away: Vec<String> = Vec::new();
                for computer in answer.away_computers.iter().chain(&answer.unavailable_computers) {
                    if !away.contains(&computer.name) {
                        away.push(computer.name.clone());
                    }
                }
                if !away.is_empty() {
                    let (are, their) = if away.len() == 1 { ("isn’t", "Its") } else { ("aren’t", "Their") };
                    notes.push(note("away", format!("{} {are} answering. {their} conversations aren’t in here.", named(&away)), LineTone::Plain, IconName::Computer));
                }
                if !answer.search_notes.is_empty() {
                    notes.push(note("standby", answer.search_notes.join(" "), LineTone::Plain, IconName::Computer));
                }
                if search.reads_on() {
                    notes.push(looking());
                }
            }
            Asked::No => {}
        }
        notes
    }
}

/// "a", "a and b", "a, b and c".
fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// "a", "a and b", "a, b and 3 more".
fn named(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [one, two] => format!("{one} and {two}"),
        [one, two, three] => format!("{one}, {two} and {three}"),
        [one, two, rest @ ..] => format!("{one}, {two} and {} more", rest.len()),
    }
}

/// Every row's face in one column.
fn face_slot(face: impl IntoElement) -> AnyElement {
    div().size(FACE).flex().flex_none().items_center().justify_center().child(face).into_any_element()
}
