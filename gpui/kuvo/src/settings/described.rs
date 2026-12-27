//! A page the box describes (`kuvo/settings/<section>`, PROTOCOL.md "A box's settings"), as the
//! rows this app draws: one way for each kind of row, in the box's words. Nothing here knows what
//! any setting is; what can be changed, what's asked first and what's refused are the box's.

use kuvo_box::areas::Level;
use kuvo_box::settings_pages::{Action, Can, Kind, Page, Row as Described, State, Tone as Said};
use serde_json::{Value, json};

use super::rows::{Act, At, Block, Chip, Control, FlowDrawn, Layout, Leading, Meter, MenuPick, Part, Pick, Push, Row, SheetOn, Step, Style, TitleAction, Tone, Trouble};

/// This app's own sheets a row may offer by name (the Vault's, on its own computer).
pub const SHEETS: [&str; 2] = ["vault-import", "vault-export"];

/// What draws a row whose kind this app has nothing for yet.
const NEWER: &str = "A newer Kuvo changes this";
const NOT_YET: &str = "Not in the desktop app yet";
/// Why what makes sure it's you first (`verified`) isn't done here: this app can't ask for it on
/// this computer (it does on a Mac).
pub(super) const VERIFIED_ELSEWHERE: &str = if cfg!(target_os = "macos") { "This needs Touch ID or your computer’s password, which this app can’t ask for here yet." } else { "This needs your computer’s password, which this app can’t ask for here yet." };

/// Why one action that makes sure it's you first can't be pressed here, by its name.
pub(super) fn verified_elsewhere(title: &str) -> String {
    let asked = if cfg!(target_os = "macos") { "Touch ID or your computer’s password" } else { "your computer’s password" };
    format!("{} needs {asked}, which this app can’t ask for here yet.", title.trim_end_matches('…'))
}

/// How a page is drawn from here.
pub struct Drawing<'a> {
    pub section: &'a str,
    /// The sections its computer's box lists, once read: a row opens only one shown there.
    pub listed: Option<&'a [kuvo_box::settings_pages::Section]>,
    /// Rows with a change on its way, by key, and what they say meanwhile.
    pub busy: &'a [(String, String)],
    /// Secrets whose field is shown to replace the one set, by row id.
    pub replacing: &'a [String],
    /// Whether the box is on the computer this app runs on.
    pub here: bool,
    pub filters: &'a std::collections::HashMap<String, String>,
    /// Whether this app makes sure it's you (Touch ID, or the computer's password) before what
    /// lets something use what's yours from now on (`verified`): it's offered only then.
    pub confirms: bool,
    /// The rows whose breakdown is open, by key.
    pub expanded: &'a [String],
    /// A list's rows as last built, kept while the page and the rest of this are as they were:
    /// a search's keystroke only picks among them (a thousand sign-ins aren't built again).
    pub lists: Option<&'a std::cell::RefCell<ListCache>>,
    /// Which reading of the page this is: a new one builds its lists again.
    pub page_stamp: u64,
}

/// The lists' rows as built, by the list's key, and how many rows were ever built (for tests).
#[derive(Default)]
pub struct ListCache {
    lists: std::collections::HashMap<String, std::rc::Rc<Built>>,
    pub built: usize,
}

/// A list's rows, each with the words a search finds it by (its name and its line, lowercase), and
/// what they were built from.
struct Built {
    stamp: Stamp,
    /// Each row, the words a search finds it by, and the filter it's under.
    rows: Vec<(Row, String, Option<String>)>,
}

#[derive(Clone, PartialEq)]
struct Stamp {
    section: String,
    page: u64,
    busy: Vec<(String, String)>,
    replacing: Vec<String>,
    expanded: Vec<String>,
    here: bool,
    confirms: bool,
}

/// `described`'s items as rows, built once for the page as it's drawn and kept for its search.
fn list_rows(described: &Described, drawing: &Drawing) -> std::rc::Rc<Built> {
    let stamp = Stamp { section: drawing.section.to_owned(), page: drawing.page_stamp, busy: drawing.busy.to_vec(), replacing: drawing.replacing.to_vec(), expanded: drawing.expanded.to_vec(), here: drawing.here, confirms: drawing.confirms };
    let build = || Built { rows: described.items.iter().map(|item| (row(item, drawing), format!("{}\n{}", item.title, item.line.as_deref().unwrap_or_default()).to_lowercase(), item.filter.clone())).collect(), stamp: stamp.clone() };
    let Some(cache) = drawing.lists else { return std::rc::Rc::new(build()) };
    let id = format!("{}/{}", drawing.section, described.id);
    if let Some(built) = cache.borrow().lists.get(&id).filter(|built| built.stamp == stamp) {
        return built.clone();
    }
    let built = std::rc::Rc::new(build());
    let mut cache = cache.borrow_mut();
    cache.built += built.rows.len();
    cache.lists.insert(id, built.clone());
    built
}

pub fn key(id: &str) -> String {
    format!("row-{id}")
}

/// Where a list's chosen filter is kept, by the list's id.
pub fn filter_key(id: &str) -> String {
    format!("row-{id}-filter")
}

/// A list drawn as a group's own, its title the heading with its Add… beside it (a menu of
/// kinds), its filters and search over its card, and a card of first steps while it's empty.
fn headed(described: &Described) -> bool {
    described.count.is_some() || !described.filters.is_empty() || !described.empty_actions.is_empty() || described.add.as_ref().is_some_and(|add| !add.menu.is_empty())
}

/// One of a row's actions as a step: a button as the box styles it, its menu where it has one.
fn step(described: &Described, action: &Action, drawing: &Drawing) -> Step {
    let style = match action.style.as_deref() {
        Some("primary") => Style::Primary,
        Some("quiet") => Style::Quiet,
        Some("destructive") => Style::Removal,
        _ => Style::Normal,
    };
    let picks = action.menu.iter().map(|each| MenuPick { label: each.title.clone(), icon: each.icon.as_deref().map(super::rows::icon_named), act: push(described, each, drawing).act, divider: each.divider, heading: each.heading.clone(), detail: each.detail.clone() }).collect::<Vec<_>>();
    let act = if picks.is_empty() { push(described, action, drawing).act } else { None };
    Step { label: action.title.clone(), icon: action.icon.as_deref().map(super::rows::icon_named), style, act, picks }
}

/// How the box says a row is drawn, where it isn't a row of its kind (`value.layout`).
fn layout_of(described: &Described) -> Option<&str> {
    described.value.as_ref()?.get("layout")?.as_str()
}

/// The page's blocks: each group a card, a list's items rows of its own, then the page's notes.
pub fn blocks(page: &Page, drawing: &Drawing) -> Vec<Block> {
    let mut blocks = Vec::new();
    for group in &page.groups {
        // What the page offers beside its title.
        if let [described] = group.rows.as_slice()
            && layout_of(described) == Some("pageAction")
            && let Some(action) = described.actions.first()
        {
            let key = key(&described.id);
            let mut step = step(described, action, drawing);
            if described.value.as_ref().is_some_and(|value| value["main"] == true) {
                step.style = Style::Primary;
            }
            let busy = drawing.busy.iter().find(|(busy, _)| *busy == key).map(|(_, words)| words.clone());
            blocks.push(Block::Title(Box::new(TitleAction { key, step, busy })));
            continue;
        }
        // Lines on the page itself: what's still being asked, and how old what's shown is.
        if !group.rows.is_empty() && group.rows.iter().all(|described| layout_of(described) == Some("said")) {
            blocks.extend(group.rows.iter().map(|described| {
                let (key, words) = (key(&described.id), described.title.clone());
                if described.value.as_ref().is_some_and(|value| value["busy"] == true) { Block::Asking { key, words } } else { Block::Note { key, words, busy: false, warning: false } }
            }));
            continue;
        }
        let mut label = group.title.clone().unwrap_or_default();
        let mut words = group.note.clone().unwrap_or_default();
        let mut rows = Vec::new();
        // A group's one row drawn on the page itself: several lines of text, written full width
        // under the group's title and words (the row's own, where the group has none), never
        // titled twice.
        if let [described] = group.rows.as_slice()
            && bare(described)
        {
            let mut drawn = row(described, drawing);
            if label.is_empty() {
                label = described.title.clone();
            }
            if words.is_empty() {
                words = described.line.clone().unwrap_or_default();
            }
            drawn.title = String::new();
            drawn.detail = String::new();
            drawn.layout = Layout::Bare;
            blocks.push(Block::Group(label, words, vec![drawn]));
            continue;
        }
        for (at, described) in group.rows.iter().enumerate() {
            if described.kind != Kind::List {
                rows.push(row(described, drawing));
                continue;
            }
            // A folded list: its one line, its items under it once it's opened.
            if described.folded {
                let open = drawing.expanded.contains(&key(&described.id));
                let mut line = Row::new(key(&described.id), described.title.clone(), described.line.clone().unwrap_or_default(), Control::Fold { open, act: Act::Expand(key(&described.id)) });
                line.badge = described.badge.as_ref().map(|badge| (badge.words.clone(), badge.tone));
                line.aside = described.aside.clone();
                rows.push(line);
                if open {
                    rows.extend(list_rows(described, drawing).rows.iter().map(|(row, ..)| row.clone()));
                }
                continue;
            }
            if headed(described) {
                // Its title as the group's heading, how many beside it, its Add… at the end.
                let heading = if label.is_empty() { described.title.clone() } else { std::mem::take(&mut label) };
                // (Empty with first steps of its own: Add… is among them, not here too.)
                let empty_with_steps = described.items.is_empty() && !described.empty_actions.is_empty();
                let mut top = Row::new(format!("{}-heading", key(&described.id)), heading, String::new(), Control::Steps(described.add.iter().filter(|_| !empty_with_steps).map(|add| step(described, add, drawing)).collect()));
                top.layout = Layout::Heading;
                top.aside = described.count.filter(|_| !described.items.is_empty()).map(|count| count.to_string());
                rows.push(top);
                if described.items.is_empty() {
                    let mut alone = Row::new(format!("{}-empty", key(&described.id)), String::new(), described.empty.clone().unwrap_or_default(), Control::Steps(described.empty_actions.iter().map(|action| step(described, action, drawing)).collect()));
                    alone.layout = Layout::Alone;
                    rows.push(alone);
                    continue;
                }
                let query = drawing.filters.get(&key(&described.id)).cloned().unwrap_or_default();
                let chosen = drawing.filters.get(&filter_key(&described.id)).cloned().filter(|chosen| described.filters.iter().any(|filter| filter.id == *chosen)).unwrap_or_else(|| "all".into());
                if described.search.is_some() || !described.filters.is_empty() {
                    let mut above = match &described.search {
                        Some(search) => Row::new(key(&described.id), String::new(), String::new(), Control::Field { unit: None, lines: None, masked: false, value: query.clone(), placeholder: search.placeholder.clone(), revision: String::new(), save: Act::Filter, more: Vec::new(), browse: None, picks: Vec::new(), busy: None }),
                        None => Row::new(format!("{}-filters", key(&described.id)), String::new(), String::new(), Control::None),
                    };
                    above.layout = Layout::Above;
                    above.chips = described.filters.iter().map(|filter| Chip { label: filter.title.clone(), on: filter.id == chosen, act: Act::Narrow { key: filter_key(&described.id), filter: filter.id.clone() } }).collect();
                    rows.push(above);
                }
                let query_lower = query.trim().to_lowercase();
                let before = rows.len();
                rows.extend(list_rows(described, drawing).rows.iter()
                    .filter(|(_, words, filter)| (query_lower.is_empty() || words.contains(&query_lower)) && (chosen == "all" || filter.as_deref() == Some(chosen.as_str())))
                    .map(|(row, ..)| row.clone()));
                if rows.len() == before {
                    rows.push(Row::new(format!("{}-empty", key(&described.id)), String::new(), described.search.as_ref().map(|search| search.empty.replace("{query}", &query)).unwrap_or_default(), Control::None));
                }
                continue;
            }
            // A list alone in a group with no heading (or whose heading matches the group) names the
            // group, and so does one first in its group under its own name (the Vault's Items, its
            // integration tokens' folded line after it); else it heads its items.
            let mut adds = described.add.as_ref().map(|add| push(described, add, drawing));
            // (An add that makes sure it's you first says why it can't be pressed here, under it.)
            let add_why = described.add.as_ref().filter(|add| add.verified && !drawing.confirms).map(|add| verified_elsewhere(&add.title));
            // Its add, where the list names its group: a button of its own at the card's end.
            let mut add_last = None;
            if (group.rows.len() == 1 && label.is_empty()) || (at == 0 || group.rows.len() == 1) && label == described.title {
                if label.is_empty() {
                    label = described.title.clone();
                }
                if words.is_empty() {
                    words = described.line.clone().unwrap_or_default();
                }
                add_last = adds.take();
            } else {
                rows.push(Row::new(if described.search.is_some() { format!("{}-heading", key(&described.id)) } else { key(&described.id) }, described.title.clone(), described.line.clone().unwrap_or_default(), adds.map_or(Control::None, |add| Control::Buttons(vec![add]))).why(add_why.clone()));
            }
            let query = drawing.filters.get(&key(&described.id)).cloned().unwrap_or_default();
            if let Some(search) = &described.search {
                rows.push(Row::new(key(&described.id), String::new(), String::new(), Control::Field { unit: None, lines: None, masked: false, value: query.clone(), placeholder: search.placeholder.clone(), revision: String::new(), save: Act::Filter, more: Vec::new(), browse: None, picks: Vec::new(), busy: None }));
            }
            let query_lower = query.trim().to_lowercase();
            let list_matches = described.title.to_lowercase().contains(&query_lower);
            let built = list_rows(described, drawing);
            let before = rows.len();
            rows.extend(built.rows.iter().filter(|(_, words, _)| query_lower.is_empty() || list_matches || words.contains(&query_lower)).map(|(row, ..)| row.clone()));
            if rows.len() == before {
                rows.push(Row::new(format!("{}-empty", key(&described.id)), String::new(), if query.is_empty() { described.empty.clone().unwrap_or_else(|| "None yet.".into()) } else { described.search.as_ref().map(|search| search.empty.replace("{query}", &query)).unwrap_or_default() }, Control::None));
            }
            if let Some(add) = add_last {
                rows.push(Row::new(format!("{}-add", key(&described.id)), String::new(), String::new(), Control::Buttons(vec![add])).why(add_why));
            }
        }
        if group.apart && let Some(first) = rows.first_mut() {
            first.apart = true;
        }
        if let Some(mark) = &group.mark {
            for row in rows.iter_mut().filter(|row| matches!(row.leading, Leading::Mark(_) | Leading::Initial(_))) {
                row.leading = Leading::None;
            }
            if let Some(first) = rows.first_mut() {
                first.group_mark = Some(mark.clone());
            }
        }
        blocks.push(Block::Group(label, words, rows));
    }
    for (ix, note) in page.notes.iter().enumerate() {
        blocks.push(Block::Note { key: format!("note-{}-{ix}", page.id), words: note.words.clone(), busy: false, warning: note.tone == Said::Warning });
    }
    blocks
}

/// Whether a row alone in its group is drawn on the page itself: text to write, several lines of it.
fn bare(described: &Described) -> bool {
    described.kind == Kind::Text && described.lines.is_some() && described.can == Some(Can::Yes)
}

/// A choice short enough to show side by side: two or three, each a word or two.
fn segmented(described: &Described) -> bool {
    (2..=3).contains(&described.choices.len()) && described.choices.iter().all(|choice| choice.line.is_none() && choice.title.chars().count() <= 14)
}

pub(super) fn row(described: &Described, drawing: &Drawing) -> Row {
    let key = key(&described.id);
    let why = described.why_not().filter(|why| !why.is_empty()).map(str::to_owned);
    // What can be changed from here says so (`can: true`); one that doesn't has nothing to change.
    let can = described.can == Some(Can::Yes);
    let at = At::of(drawing.section, described);
    // (What a choice asks first is asked whichever way it's picked: from the row, or by Undo.)
    let change = |value: Value| {
        let asks = described.choices.iter().find(|choice| value == choice.id.as_str()).and_then(|choice| choice.confirm.clone());
        Act::Change { at: At { confirm: asks.or_else(|| at.confirm.clone()), ..at.clone() }, value, asked: false }
    };
    let mut why = why;
    // (A change on its way from here, and what the box says the row is doing itself.)
    let sending = drawing.busy.iter().find(|(busy, _)| *busy == key).map(|(_, words)| words.clone());
    let busy = described.busy.clone().or_else(|| sending.clone());
    // An account's actions as the box places them (`settings.tabs`): buttons, and the rest in its
    // "…" menu; what the row itself is doing (Updating…) beside them, its buttons kept.
    let adds = layout_of(described) == Some("add") && described.kind == Kind::Actions && described.actions.len() == 1;
    let placed = described.kind == Kind::Actions && described.actions.iter().any(|action| action.placement.is_some());
    // (A field keeps what's typed while its change goes, and a whole by its parts its bar: each
    // says it's busy in itself. A choice or a switch stays as it is until the box answers: drawn
    // as a spinner meanwhile, the row would flicker at each pick.)
    let keeps = matches!(described.kind, Kind::Text | Kind::Number | Kind::Folder | Kind::Secret | Kind::Meter | Kind::Choice) && (described.can == Some(Can::Yes) || described.kind == Kind::Meter)
        || described.kind == Kind::Switch && described.actions.is_empty() && described.can == Some(Can::Yes);
    let control = if let Some(words) = sending.clone().filter(|_| placed) {
        Control::Busy(words)
    } else if placed {
        let (menu, buttons): (Vec<&Action>, Vec<&Action>) = described.actions.iter().filter(|action| !in_trouble(described, &action.id)).partition(|action| action.placement.as_deref() == Some("menu"));
        let buttons: Vec<Push> = buttons.into_iter().map(|action| push(described, action, drawing)).collect();
        let menu: Vec<Push> = menu.into_iter().map(|action| push(described, action, drawing)).collect();
        match (buttons.is_empty(), menu.is_empty(), described.busy.clone()) {
            (true, true, None) => Control::None,
            (false, true, None) => Control::Buttons(buttons),
            (_, _, busy) => Control::Thing { buttons, menu, switch: None, busy },
        }
    } else if let Some(words) = busy.clone().filter(|_| !keeps) {
        Control::Busy(words)
    } else {
        match described.kind {
            Kind::Switch if !described.actions.is_empty() => {
                // A thing in a list (a server): what it offers now as buttons, what asks first
                // (a form, a confirm) in its "…" menu, then its switch.
                let (asks, now): (Vec<&Action>, Vec<&Action>) = described.actions.iter().partition(|action| action.form.is_some() || action.confirm.is_some());
                Control::Thing {
                    busy: None,
                    buttons: now.into_iter().map(|action| push(described, action, drawing)).collect(),
                    menu: asks.into_iter().map(|action| push(described, action, drawing)).collect(),
                    switch: Some((described.is_on(), can.then(|| change(json!(!described.is_on()))))),
                }
            }
            Kind::Switch => Control::Switch { on: described.is_on(), act: can.then(|| change(json!(!described.is_on()))) },
            Kind::Choice => {
                // (The box's words where it gives them: a model with its thinking.)
                let shown = described.shown.clone().or_else(|| described.chosen().map(|choice| choice.title.clone())).or_else(|| described.words().map(str::to_owned)).unwrap_or_default();
                if can && (described.id == "new-model" || described.choices.iter().any(|choice| choice.model.is_some())) {
                    Control::ModelChoice { shown, choices: described.choices.clone(), chosen: described.words().unwrap_or_default().to_owned(), at: at.clone() }
                } else if described.look.as_deref() == Some("rows") {
                    Control::Options(described.choices.iter().map(|choice| Pick { id: choice.id.clone(), title: choice.title.clone(), line: choice.line.clone(), act: (can && choice.can_be_picked()).then(|| change(json!(choice.id))), chosen: Some(choice.id.as_str()) == described.words() }).collect())
                } else if can && segmented(described) {
                    Control::Segments(described.choices.iter().map(|choice| (choice.title.clone(), Some(change(json!(choice.id))), Some(choice.id.as_str()) == described.words())).collect())
                } else if can {
                    Control::Menu { shown: Some(shown), lines: described.choices.iter().enumerate().filter_map(|(ix, choice)| choice.divider.then_some(ix)).collect(), choices: described.choices.iter().map(|choice| (choice.title.clone(), choice.line.clone(), choice.mark.clone(), Some(change(json!(choice.id))), Some(choice.id.as_str()) == described.words())).collect() }
                } else {
                    Control::Text(shown)
                }
            }
            Kind::Status => Control::Text(match (&described.unit, described.value.as_ref().and_then(Value::as_f64)) {
                (Some(unit), Some(value)) => unit.display(value),
                _ => shown_value(described),
            }),
            // A folder said in its line, with the one button that chooses another.
            Kind::Folder if let Some((folder, button)) = described.folder.as_ref().and_then(|folder| Some((folder, folder.button.clone()?))) => match busy.clone() {
                Some(words) => Control::Busy(words),
                None => Control::Buttons(vec![Push { label: button, act: can.then(|| Act::Folder { at: at.clone(), words: folder.clone() }), removes: false, detail: None, checked: false, divider: false, heading: None }]),
            },
            Kind::Text | Kind::Number | Kind::Folder => {
                let value = shown_value(described);
                if can {
                    let save = Act::Save { at: at.clone(), number: described.kind == Kind::Number };
                    Control::Field {
                        unit: described.unit.as_ref().map(|unit| unit.name.clone()),
                        lines: described.lines.as_ref().map(|lines| (lines.min, lines.max)),
                        masked: false,
                        value,
                        placeholder: described.placeholder.clone().unwrap_or_default(),
                        revision: described.revision.clone(),
                        save,
                        more: Vec::new(),
                        browse: described.folder.as_ref().map(|folder| Act::Folder { at: at.clone(), words: folder.clone() }),
                        picks: described.suggestions.iter().map(|pick| Push::new(pick.title.clone(), change(json!(pick.value)))).collect(),
                        busy: busy.clone(),
                    }
                } else {
                    Control::Text(match (&described.unit, described.value.as_ref().and_then(Value::as_f64)) {
                        (Some(unit), Some(value)) => unit.display(value),
                        _ => value,
                    })
                }
            }
            Kind::Secret => {
                let replacing = drawing.replacing.contains(&described.id);
                let save = Act::Save { at: at.clone(), number: false };
                let said = described.secret_words.clone().unwrap_or_else(|| kuvo_box::settings_pages::SecretWords { replace: "Replace".into(), remove: "Remove".into(), cancel: "Cancel".into() });
                let field = |more: Vec<Push>| Control::Field { unit: None, lines: None, masked: true, value: String::new(), placeholder: described.placeholder.clone().unwrap_or_default(), revision: described.revision.clone(), save: save.clone(), more, browse: None, picks: Vec::new(), busy: busy.clone() };
                match (can, described.set, replacing) {
                    (false, set, _) => Control::Text(described.shown.clone().unwrap_or_else(|| if set { "Set".into() } else { "Not set".into() })),
                    (true, false, _) => field(Vec::new()),
                    (true, true, true) => field(vec![Push::new(said.cancel, Act::Replacing { row: described.id.clone(), on: false })]),
                    (true, true, false) => Control::Buttons(vec![Push::new(said.replace, Act::Replacing { row: described.id.clone(), on: true }), Push::new(said.remove, change(Value::Null))]),
                }
            }
            Kind::Actions if adds => Control::Steps(described.actions.iter().map(|action| step(described, action, drawing)).collect()),
            Kind::Actions => {
                // One that can't be done from here says why under the row, in the box's words.
                if why.is_none() {
                    why = described.actions.iter().find_map(|action| action.why_not().filter(|why| !why.is_empty()).map(str::to_owned));
                }
                let pushes: Vec<Push> = described.actions.iter().map(|action| push(described, action, drawing)).collect();
                // (Three answers to one question, none asking for a form: each its own button.)
                let answers = pushes.len() == 3 && described.actions.iter().all(|action| action.form.is_none());
                match pushes.len() {
                    0 => Control::Text(described.words().unwrap_or_default().to_owned()),
                    // Past two, a menu, in the box's words as they are; one that can't be done
                    // from here is still listed, and can't be picked.
                    1 | 2 => Control::Buttons(pushes),
                    3 if answers => Control::Buttons(pushes),
                    _ => Control::Menu { shown: None, lines: Vec::new(), choices: pushes.into_iter().map(|push| (push.label, None, None, push.act, false)).collect() },
                }
            }
            Kind::Meter if !described.windows.is_empty() => Control::Windows(
                described
                    .windows
                    .iter()
                    .map(|window| Meter {
                        title: window.title.clone(),
                        // COMPAT(2027-03-11): an older box's path; its removal is filed with the app's other old-box fallbacks.
                        // (An older box's words aren't sent: this app's then.)
                        said: window.words.clone().unwrap_or_else(|| format!("{}% used", (window.used * 100.).round() as u32)),
                        share: window.used.clamp(0., 1.) as f32,
                        level: window.level.unwrap_or(Level::Calm),
                        resets_at: window.resets,
                        resets: window.reset_words.clone(),
                    })
                    .collect(),
            ),
            // A whole by its parts (none yet while it's first measured).
            Kind::Meter => {
                let parts: f64 = described.parts.iter().map(|part| part.value.max(0.)).sum();
                let whole = described.whole.unwrap_or_default().max(parts);
                Control::Parts(described.parts.iter().map(|part| Part { title: part.title.clone(), words: part.words.clone(), share: if whole > 0. { (part.value.max(0.) / whole) as f32 } else { 0. } }).collect())
            }
            // The list it opens, to pick several from.
            Kind::Open if described.pick.is_some() => Control::Opens(Act::Picks(described.id.clone())),
            Kind::Open => match (&described.section, &described.address) {
                // What it opens here, over its page (an integration's token in the Vault).
                // COMPAT(2027-03-11): a box from before that gives no form: its row opens Integrations, below.
                // Goes when all supported peers, clients and rollback releases use the replacement.
                _ if let Some(action) = described.actions.iter().find(|action| action.form.is_some()) => push(described, action, drawing).act.map_or(Control::None, Control::Opens),
                // (One its computer doesn't show leads nowhere: nothing to press, whatever else the row offers.)
                // (Where what's there is what to do next, the box names it: a button with its words.)
                (Some(section), _) if super::layout::leads_to(section, drawing.listed) && let Some(open) = described.actions.iter().find(|action| action.id == "open") => {
                    Control::Buttons(vec![Push::new(open.title.clone(), Act::Section(section.clone()))])
                }
                (Some(section), _) if super::layout::leads_to(section, drawing.listed) => Control::Opens(Act::Section(section.clone())),
                (Some(_), _) => Control::None,
                (None, _) if let Some(integration) = &described.integration => Control::Opens(Act::Integration { id: integration.clone(), computer: described.integration_computer.clone() }),
                (None, Some(address)) if opens(address, drawing.here) => Control::Opens(Act::Open(address.clone())),
                _ => Control::None,
            },
            // A flow the box leads (signing in, pairing): to come with Accounts (#741).
            // BOX-NEEDED: `steps` isn't answered by a box yet (PROTOCOL.md: "to come, with Accounts").
            Kind::Steps => Control::Text(NOT_YET.into()),
            // What only an installed app draws, by name: none is drawn here yet, so its why, or that.
            Kind::Custom => Control::Text(if why.is_some() { String::new() } else { NOT_YET.into() }),
            Kind::List => Control::None,
            Kind::Unknown => Control::Text(NEWER.into()),
        }
    };
    // One that makes sure it's you first is drawn, and can't be pressed here: its row says why,
    // naming it (the row's other actions work here).
    if why.is_none()
        && !drawing.confirms
        && let Some(action) = described.actions.iter().chain(described.add.iter()).find(|action| action.verified)
    {
        why = Some(verified_elsewhere(&action.title));
    }
    let mut drawn = Row::new(key, described.title.clone(), described.line.clone().unwrap_or_default(), control).warning(described.tone == Said::Warning).why(why);
    drawn.mono = described.mono;
    if adds {
        drawn.layout = Layout::Add;
    }
    // An action's row with a size: the size before its buttons.
    if described.kind == Kind::Actions
        && let (Some(unit), Some(value)) = (&described.unit, described.value.as_ref().and_then(Value::as_f64))
    {
        drawn.aside = Some(unit.display(value));
    }
    drawn.badge = described.badge.as_ref().map(|badge| (badge.words.clone(), badge.tone));
    use super::rows::AccountLayout;
    let account = described.value.as_ref().filter(|_| drawing.section == super::layout::EVERY_ACCOUNT);
    drawn.account_layout = match account.and_then(|value| value["layout"].as_str()) {
        Some("agentsDown") => Some(AccountLayout::Banner),
        Some("everyAccount") => Some(AccountLayout::Everywhere {
            chip: account.and_then(|value| value["chip"].as_str()).filter(|chip| !chip.is_empty()).map(str::to_owned),
            ready: account.is_some_and(|value| value["ready"] == true),
            all_places: account.and_then(|value| value["whereAll"].as_str()).map(str::to_owned),
            troubles: troubles(described).map(|trouble| {
                let text = |key: &str| trouble[key].as_str().unwrap_or_default().to_owned();
                let action = trouble["action"].as_str().and_then(|id| described.find_action(id));
                Trouble { words: text("words"), detail: text("detail"), push: action.map(|action| push(described, action, drawing)), why: trouble["why"].as_str().map(str::to_owned) }
            }).collect(),
        }),
        _ => None,
    };
    if matches!(drawn.account_layout, Some(AccountLayout::Banner)) {
        // (Its own sign is all it has.)
    } else if let Some(provider) = account.and_then(|value| value["provider"].as_str()) {
        drawn = drawn.leading(Leading::Provider(provider.to_owned()));
    } else if let Some(mark) = &described.mark {
        drawn = drawn.leading(Leading::Mark(mark.clone()));
    } else if let Some(route) = &described.logo {
        drawn = drawn.leading(Leading::Logo { route: route.clone(), name: described.title.clone() });
    } else if let Some(face) = &described.face {
        drawn = drawn.leading(Leading::Face { bot: face.bot.clone(), look: face.look.clone() });
    } else if let Some(icon) = &described.icon {
        let icon = super::rows::icon_named(icon);
        drawn = drawn.leading(if described.plain_icon { Leading::Plain(icon) } else { Leading::Icon(icon) });
    } else if drawing.section == super::layout::EVERY_ACCOUNT && described.kind == Kind::Actions {
        // (An account whose service has no mark: its name's first letter, so the rows line up.)
        drawn = drawn.leading(Leading::Initial(described.title.clone()));
    }
    match described.state {
        Some(State::Going) => drawn.leading = Leading::Going,
        Some(State::Done) => drawn.leading = Leading::Done,
        Some(State::Failed) => drawn.leading = Leading::Failed,
        Some(State::Other) | None => {}
    }
    drawn.tags = described.tags.clone();
    drawn.standing = described.standing.as_ref().map(|standing| (standing.words.clone(), standing.icon.as_deref().map(super::rows::icon_named)));
    // A program's version (or that it's being checked) in its own slot beside the row: the row
    // never grows a line as it comes.
    if drawn.aside.is_none() {
        // (Where an account is, only where one of the computers doesn't have it.)
        let place = account.and_then(|value| value["where"].as_str()).map(str::to_owned);
        drawn.aside = described.version_words.clone().or_else(|| described.aside.clone()).or(place);
    }
    drawn.measuring = described.measuring && drawn.aside.is_none();
    if matches!(&drawn.control, Control::Text(words) if words.is_empty()) {
        drawn.control = Control::None;
    }
    drawn.said = described.said.as_ref().map(|said| super::rows::Said {
        words: said.words.clone(),
        undo: said.undo.as_ref().filter(|_| can).map(|undo| (undo.title.clone(), change(undo.value.clone()))),
    });
    drawn.notice = described.notice.as_ref().map(|notice| (notice.words.clone(), if notice.tone == Said::Warning { Tone::Warning } else { Tone::Quiet }));
    // (A choice draws no buttons of its own: what its notice asks for is in the notice.)
    if drawn.notice.is_some() && described.kind == Kind::Choice {
        drawn.notice_act = described.actions.first().map(|action| push(described, action, drawing));
    }
    drawn.flow = described.flow.as_ref().map(|flow| {
        let at = At::of(drawing.section, described);
        // (The action that takes a pasted address is drawn beside its field, not as a button.)
        let taken = flow.code.as_ref().map(|code| code.action.as_str());
        FlowDrawn {
            state: flow.state,
            title: flow.title.clone(),
            line: flow.line.clone(),
            buttons: flow.actions.iter().filter(|action| Some(action.id.as_str()) != taken).map(|action| push(described, action, drawing).signing_in()).collect(),
            code: flow.code.as_ref().map(|code| {
                let title = flow.actions.iter().find(|action| action.id == code.action).map_or_else(|| "Send".to_owned(), |action| action.title.clone());
                (code.placeholder.clone(), title, Act::Code { at, action: code.action.clone() })
            }),
        }
    });
    drawn
}

/// What's wrong with an account, on each computer where something is (`everyAccount`).
fn troubles(described: &Described) -> impl Iterator<Item = &Value> {
    described.value.as_ref().and_then(|value| value["troubles"].as_array()).into_iter().flatten()
}

/// Whether the action `id` is a trouble's own button, drawn beside it and not at the row's end.
fn in_trouble(described: &Described, id: &str) -> bool {
    troubles(described).any(|trouble| trouble["action"] == id)
}

/// Reads the page again, on the card of what can't be read (`settings_pages::damaged`).
const READ_AGAIN: &str = "read-again";

/// A web page is opened at any box's word; anything else only at the word of the box on this
/// computer (its own Software Update).
fn opens(address: &str, here: bool) -> bool {
    here || address.starts_with("https://") || address.starts_with("http://")
}

impl Push {
    /// A flow's button: the page it opens is the flow's own (a sign-in), opened as given.
    fn signing_in(mut self) -> Self {
        self.act = self.act.map(|act| match act {
            Act::Open(address) => Act::OpenSignIn(address),
            other => other,
        });
        self
    }
}

/// One of a row's actions as a button: it opens its address itself, or asks the box.
pub(super) fn push(described: &Described, action: &Action, drawing: &Drawing) -> Push {
    let act = match (&action.opens, action.why_not()) {
        _ if action.verified && !drawing.confirms => None,
        (_, Some(_)) => None,
        (Some(address), None) => opens(address, drawing.here).then(|| Act::Open(address.clone())),
        (None, None) if let Some(account) = &action.account_action => Some(account_act(account, &action.title)),
        (None, None) if action.id == READ_AGAIN => Some(Act::ReadAgain),
        (None, None) if action.copies.is_some() => action.copies.clone().map(Act::Copy),
        (None, None) if action.sheet.as_deref() == Some("remove-kuvo") => Some(Act::RemoveKuvo),
        (None, None) if action.sheet.as_deref() == Some("cancel-sandbox") => Some(Act::CancelSandbox),
        (None, None) if let Some(sheet) = action.sheet.as_deref().filter(|sheet| SHEETS.contains(sheet)) => Some(Act::Sheet(sheet.to_owned())),
        (None, None) => Some(match &action.form {
            Some(form) => Act::Form { at: At::of(drawing.section, described), action: action.id.clone(), form: form.clone().into() },
            // (Held to the revision it's drawn from, what it asks first with it.)
            None => Act::Do { at: At { revision: action.was.clone().unwrap_or_else(|| described.revision.clone()), ..At::of(drawing.section, described) }, action: action.id.clone(), confirm: action.confirm.clone(), asked: false },
        }),
    };
    Push { label: action.title.clone(), act, removes: action.style.as_deref() == Some("destructive"), detail: action.detail.clone(), checked: action.checked == Some(true), divider: action.divider, heading: action.heading.clone() }
}

/// An account's Sign In or Add Another Account: this app's own sheets, for the account the box names.
pub(super) fn account_act(account: &kuvo_box::settings_pages::AccountAction, title: &str) -> Act {
    let side = if account.side == "engine" { kuvo_box::accounts::Side::Engine } else { kuvo_box::accounts::Side::Agents };
    let sheet_title = account.sheet_title.clone().unwrap_or_else(|| title.trim_end_matches('…').to_owned());
    let (id, name) = (account.account.clone(), account.name.clone());
    let on = SheetOn { computer: account.computer.clone(), note: account.note.clone(), mark: account.mark.clone() };
    if account.kind == "addAccount" {
        Act::AddAgent { account: id, name, sheet_title, on }
    } else {
        Act::SignIn { side, account: id, name, sheet_title, on }
    }
}

/// The sheet that signs in to `account` on `computer` (none: the window's), as Accounts offers it:
/// on a row that has it there, in one's menu, or by Add Account….
pub(super) fn sign_in_sheet(page: &Page, account: &str, computer: Option<&str>) -> Option<Act> {
    let actions = || page.rows().flat_map(|row| &row.actions).flat_map(|action| std::iter::once(action).chain(&action.menu));
    let own = actions().filter_map(|action| action.account_action.as_ref().map(|sheet| (sheet, action.title.as_str())));
    let choices = actions().flat_map(|action| {
        let fields = action.form.iter().flat_map(|form| &form.fields);
        fields.flat_map(|field| &field.choices).filter_map(|choice| choice.account_action.as_ref()).map(|sheet| (sheet, action.title.as_str()))
    });
    own.chain(choices)
        .find(|(sheet, _)| sheet.kind == "signIn" && sheet.account == account && sheet.computer.as_deref() == computer)
        .map(|(sheet, title)| account_act(sheet, title))
}

/// The key of the row with the account `known` (`account-agents-codex-cli`; empty: whichever comes
/// first) of `computer` (its key; empty: the window's).
pub(super) fn account_row(page: &Page, known: &str, computer: &str) -> Option<String> {
    let is_it = |on: &Value| {
        let there = if computer.is_empty() { on["here"] == true } else { on["computer"] == computer };
        there && (known.is_empty() || format!("account-{}-{}", on["side"].as_str().unwrap_or_default(), on["account"].as_str().unwrap_or_default()) == known)
    };
    page.rows().find(|row| row.value.as_ref().and_then(|value| value["on"].as_array()).into_iter().flatten().any(is_it)).map(|row| key(&row.id))
}

fn shown_value(row: &Described) -> String {
    match row.value.as_ref() {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) if row.unit.is_some() => row.unit.as_ref().unwrap().number(number.as_f64().unwrap_or_default()),
        Some(Value::Null) | None => String::new(),
        Some(value) => value.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(actions: Value) -> Control {
        let page: Page = serde_json::from_value(json!({ "id": "asks", "title": "Asks", "groups": [{ "id": "now", "rows": [
            { "id": "ask", "title": "May it read your passwords?", "kind": "actions", "revision": "r1", "actions": actions }
        ] }] }))
        .unwrap();
        let filters = std::collections::HashMap::new();
        let drawing = Drawing { section: "asks", listed: None, busy: &[], replacing: &[], here: true, filters: &filters, expanded: &[], confirms: false, lists: None, page_stamp: 0 };
        match blocks(&page, &drawing).into_iter().next() {
            Some(Block::Group(_, _, mut rows)) => rows.remove(0).control,
            _ => panic!("no group"),
        }
    }

    /// A choice or a switch keeps its control while its change goes (#5210: the whole row went
    /// to a spinner and back, a flicker, each time Summarize long conversations at was picked).
    #[test]
    fn a_choice_or_a_switch_keeps_its_control_while_its_change_goes() {
        let page: Page = serde_json::from_value(json!({ "id": "conversations", "title": "Conversations", "groups": [{ "id": "context", "rows": [
            { "id": "compaction", "title": "Summarize long conversations at", "kind": "choice", "revision": "r1", "value": "400000", "can": true,
              "choices": [{ "id": "200000", "title": "200k tokens" }, { "id": "400000", "title": "400k tokens" }, { "id": "600000", "title": "600k tokens" }, { "id": "never", "title": "Never (large windows)" }] },
            { "id": "offers", "title": "Offer to save sign-ins", "kind": "switch", "revision": "r2", "value": true, "can": true }
        ] }] }))
        .unwrap();
        let filters = std::collections::HashMap::new();
        let busy = [("row-compaction".to_owned(), "Saving…".to_owned()), ("row-offers".to_owned(), "Saving…".to_owned())];
        let drawing = Drawing { section: "conversations", listed: None, busy: &busy, replacing: &[], here: true, filters: &filters, expanded: &[], confirms: false, lists: None, page_stamp: 0 };
        let Some(Block::Group(_, _, rows)) = blocks(&page, &drawing).into_iter().next() else { panic!("no group") };
        assert!(matches!(&rows[0].control, Control::Menu { shown: Some(shown), .. } if shown == "400k tokens"), "{:?}", rows[0].control);
        assert!(matches!(rows[1].control, Control::Switch { on: true, .. }), "{:?}", rows[1].control);
    }

    #[test]
    fn three_answers_to_a_question_are_three_buttons_and_more_or_a_form_a_menu() {
        let answers = json!([
            { "id": "deny", "title": "Don't Allow" },
            { "id": "once", "title": "Allow Once" },
            { "id": "always", "title": "Always Allow…", "confirm": { "title": "Always allow it?", "button": "Always Allow" } }
        ]);
        match drawn(answers) {
            Control::Buttons(pushes) => assert_eq!(pushes.iter().map(|push| push.label.as_str()).collect::<Vec<_>>(), ["Don't Allow", "Allow Once", "Always Allow…"]),
            _ => panic!("three answers aren't three buttons"),
        }
        let with_form = json!([
            { "id": "a", "title": "One" }, { "id": "b", "title": "Two" },
            { "id": "c", "title": "Three…", "form": { "title": "Three", "submit": "Go", "fields": [] } }
        ]);
        assert!(matches!(drawn(with_form), Control::Menu { .. }));
        let four = json!([{ "id": "a", "title": "A" }, { "id": "b", "title": "B" }, { "id": "c", "title": "C" }, { "id": "d", "title": "D" }]);
        assert!(matches!(drawn(four), Control::Menu { .. }));
    }

    #[test]
    fn what_makes_sure_its_you_first_is_drawn_and_cant_be_pressed_here_and_says_why() {
        let page: Page = serde_json::from_value(json!({ "id": "things", "title": "Things", "groups": [{ "id": "one", "rows": [
            { "id": "thing", "title": "A thing", "kind": "actions", "revision": "r1", "actions": [{ "id": "grant", "title": "Let It Use…", "verified": true }, { "id": "remove", "title": "Remove" }] }
        ] }] }))
        .unwrap();
        let filters = std::collections::HashMap::new();
        let drawing = Drawing { section: "things", listed: None, busy: &[], replacing: &[], here: true, filters: &filters, expanded: &[], confirms: false, lists: None, page_stamp: 0 };
        let Some(Block::Group(_, _, rows)) = blocks(&page, &drawing).into_iter().next() else { panic!("no group") };
        let Control::Buttons(pushes) = &rows[0].control else { panic!("not buttons") };
        assert!(pushes[0].act.is_none() && pushes[1].act.is_some());
        assert_eq!(rows[0].why.as_deref(), Some(verified_elsewhere("Let It Use…").as_str()));
        // Where the app asks (on a Mac): offered, and nothing said.
        let drawing = Drawing { confirms: true, ..drawing };
        let Some(Block::Group(_, _, rows)) = blocks(&page, &drawing).into_iter().next() else { panic!("no group") };
        let Control::Buttons(pushes) = &rows[0].control else { panic!("not buttons") };
        assert!(pushes[0].act.is_some() && rows[0].why.is_none());
    }
}
