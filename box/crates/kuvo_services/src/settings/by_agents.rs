//! An agent's way to these pages: `settings_read` and `settings_change`. They read and change a
//! page as its own controls do (`mutate`, with the row's revision), so an agent can do nothing a
//! person's click can't, and an open page shows it at once. What an agent may do by itself is the
//! row's mark (`kuvo_protocol::settings_pages::marks`). Only Requested values can move from
//! a card to an Undo when the conversation verified the user's request. A secret is never said, nor taken from an agent. One on another of the person's
//! computers is judged and changed there, the same way (`from_others`).
use super::{from_others::Elsewhere, *};
use crate::proposals::Later;
use kuvo_protocol::settings_pages::{marks::{Mark, mark}, sections};
use kuvo_server::WeakDispatcher;
use std::fmt::Write as _;
use std::sync::OnceLock;

/// The most rows (and a list's items) a page says before it asks to look for one by words.
const ROWS: usize = 60;
/// The most of a text a page says of one row; asked for that row, it's all said.
const SHORT: usize = 200;

/// What an action asks before it's done, as its page asks it: on its confirmation, or over its form.
pub(super) fn what_it_asks(action: &Value) -> Option<&str> {
    let form = action["form"]["title"].as_str().filter(|title| title.ends_with('?'));
    action["confirm"]["title"].as_str().filter(|asks| !asks.is_empty()).or(form)
}

/// What came of a change an agent asked for.
pub enum Asked {
    Done(Box<Did>),
    Refused(String),
    /// The person decides, on a card.
    Card(Box<Wanted>),
}

/// What was done at once.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Did {
    /// What it was and what it is now, for the agent.
    pub told: String,
    /// Its line in the conversation, where the person can take it back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<Step>,
}

/// The line of a change that can be taken back: whose it is, what it is now, and the way back.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Step {
    pub title: String,
    pub words: String,
    pub back: Back,
}

/// What a setting was before, and what it was changed to: only from that is it put back.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Back {
    pub(super) section: String,
    pub(super) row: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) action: Option<String>,
    pub(super) before: Value,
    pub(super) set: Value,
}

impl Back {
    /// Whether it's a change an agent makes without asking: only such a one has an Undo.
    fn may(&self, seen: Seen, control: Option<&Value>) -> bool {
        matches!(judged(seen, &self.row, self.action.as_deref(), control), Mark::Does | Mark::Requested)
    }
}

/// A page, and whose agent reads it: one here, or one on another of the person's computers.
#[derive(Clone, Copy)]
pub(super) struct Seen {
    pub(super) section: Section,
    pub(super) other: bool,
}

impl From<Section> for Seen {
    fn from(section: Section) -> Self {
        Self { section, other: false }
    }
}

/// What only the person says of a computer, not another computer for them: what agents there may
/// do, and whether it takes work from the others. The first is for every computer at once.
const PERMISSIONS: &str = "Permissions are for all the person's computers, and aren't changed through another one: use this computer's own page (leave out computer).";
const TAKES_WORK: &str = "Whether a computer takes work from the person's others is only theirs to say: Settings › that computer.";

/// A change the person is to decide on, as it's kept until they do: never a secret.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Wanted {
    pub(super) section: String,
    pub(super) row: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) action: Option<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub(super) value: Value,
    /// Its form's fields the agent gave; the others stay as the form has them.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub(super) values: Value,
    /// What it's called, said when it's turned down.
    #[serde(default)]
    pub title: String,
    /// What its page asks for it ("Delete 14 archived sessions?"): its card's title, whatever its
    /// page says later.
    #[serde(skip)]
    pub(super) asked: Option<String>,
}

impl Wanted {
    /// What it's about: the same conversation's later wish about the same thing replaces it.
    pub fn key(&self) -> String {
        let action = self.action.as_deref().map(|action| format!("/{action}")).unwrap_or_default();
        format!("setting:{}/{}{action}", self.section, self.row)
    }
}

#[derive(Clone)]
pub struct AgentSettings {
    pub(super) settings: Arc<Settings>,
    dispatcher: Arc<OnceLock<WeakDispatcher>>,
    pub(super) others: Arc<OnceLock<Arc<dyn Elsewhere>>>,
    pub(super) app: AppSettings,
}

/// The agent's own words for what it wants, checked for their shape alone.
struct Given<'a> {
    section: Section,
    row: &'a str,
    action: Option<&'a str>,
    value: &'a Value,
    values: &'a Value,
}

/// What an agent may do with a row (`action`: none) or one of its actions, as its page has it now.
/// A mark beside the page says it; what a control itself warns of is never done without asking.
pub(super) fn judged(seen: impl Into<Seen>, row: &str, action: Option<&str>, control: Option<&Value>) -> Mark {
    let Seen { section, other } = seen.into();
    match section {
        Section::Permissions if other => return Mark::Never(PERMISSIONS),
        Section::Computer if other && row == "other-computers" => return Mark::Never(TAKES_WORK),
        Section::Away if row.starts_with("other-computers:") => return Mark::Never(TAKES_WORK),
        _ => {}
    }
    let marked = mark(pages::marks(section), row, action);
    let warns = control.is_some_and(|control| {
        ["confirm", "sheet", "opens"].iter().any(|key| control.get(key).is_some()) || control["style"] == "destructive"
    });
    match marked {
        Mark::Requested if other || warns => Mark::Asks,
        Mark::Does if warns => Mark::Asks,
        _ => marked,
    }
}

/// Whether an agent names the app's own page (`super::app`), which no computer keeps.
pub fn is_app(page: &str) -> bool {
    page.trim().eq_ignore_ascii_case(app::PAGE)
}

pub(crate) fn is_instructions(page: &str) -> bool {
    named(page) == Ok(Section::Instructions)
}

/// The page an agent names: by its id, or as it's titled.
fn named(page: &str) -> Result<Section, String> {
    let asked = page.trim().to_lowercase().replace(['_', ' '], "-");
    let by_title = || sections::SECTIONS.iter().find(|each| each.title.to_lowercase().replace(' ', "-") == asked).and_then(|each| Section::parse(each.id).ok());
    let section = Section::parse(&asked).ok().or_else(by_title)
        .ok_or_else(|| format!("There's no settings page called {page}. The pages: {}.", listed().map(Section::id).collect::<Vec<_>>().join(", ")))?;
    if section == Section::Vault { Err(vault::VAULTS.into()) } else { Ok(section) }
}

/// The pages an agent can read: every one but the Vault.
fn listed() -> impl Iterator<Item = Section> {
    Section::ALL.into_iter().filter(|section| *section != Section::Vault)
}

pub(super) fn title_of(section: Section) -> &'static str {
    sections::described(section.id()).map_or(section.id(), |each| each.title)
}

/// Where the person finds a page's row in the app, which draws some pages on another's: its name
/// there. (`gpui/kuvo/src/settings/layout.rs` has the same places.)
fn place(section: Section, row: &str) -> &'static str {
    match section {
        Section::Clock => "General",
        Section::Browser if row.is_empty() => "General, and Vault for saving sign-ins",
        Section::Browser if row == "search-engine" => "General",
        Section::Browser => "Vault",
        Section::Instructions | Section::NewSessions | Section::Models => "Sessions",
        Section::Worktrees => "Projects",
        Section::Computer => "Overview",
        Section::Usage if row == "underTenPercent" => "Notifications",
        Section::Usage => "Accounts",
        _ => title_of(section),
    }
}

/// The same for an agent that reads the page by its own title, where that's another.
fn drawn_on(section: Section) -> String {
    match place(section, "") {
        same if same == title_of(section) => String::new(),
        place => format!(" (the user finds it in Settings › {place})"),
    }
}

/// A page whose words can hold a key (a server's command, address or error): only what's switched
/// or picked is said of it.
pub(super) fn guarded(section: Section) -> bool {
    section == Section::Mcp
}

/// A field whose value is never said, nor taken from an agent.
fn secret(field: &Value) -> bool {
    matches!(field["kind"].as_str(), Some("secret" | "pairs" | "file")) || field["secret"] == true
}

fn cut(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_owned(),
    }
}

/// A value as an agent would send it, with its words where they differ. None: there's none to say.
pub(super) fn value_words(field: &Value, value: &Value, most: usize) -> Option<String> {
    if secret(field) {
        return None;
    }
    let unit = &field["unit"];
    let in_unit = |number: f64| {
        let factor = unit["factor"].as_f64().filter(|factor| *factor > 1.)?;
        Some(format!(" ({} {})", (number / factor * 10.).round() / 10., unit["name"].as_str()?))
    };
    match (field["kind"].as_str().unwrap_or_default(), value) {
        ("choice", Value::String(id)) => {
            let title = field["choices"].as_array().into_iter().flatten().find(|each| each["id"] == *id).and_then(|each| each["title"].as_str());
            Some(match title.filter(|title| title != id) {
                Some(title) => format!("\"{id}\" ({title})"),
                None => format!("\"{id}\""),
            })
        }
        (_, Value::Bool(on)) => Some(on.to_string()),
        (_, Value::Number(number)) => Some(format!("{number}{}", number.as_f64().and_then(in_unit).unwrap_or_default())),
        ("status", Value::String(words)) => Some(words.clone()),
        (_, Value::String(text)) => {
            let name = unit["name"].as_str().filter(|_| !text.is_empty()).map(|name| format!(" {name}")).unwrap_or_default();
            Some(format!("{}{name}", json!(cut(text, most))))
        }
        _ => None,
    }
}

/// The same for the person: on, off, a choice's title, a text without its marks.
pub(super) fn person_words(field: &Value, value: &Value) -> Option<String> {
    if secret(field) {
        return None;
    }
    match value {
        Value::Bool(on) => Some(if *on { "On" } else { "Off" }.into()),
        Value::String(text) if field["kind"] == "choice" => Some(field["choices"].as_array().into_iter().flatten()
            .find(|each| each["id"] == *text).and_then(|each| each["title"].as_str()).unwrap_or(text).into()),
        // (A folder's or a number's placeholder is what's used while it's empty; any other is an
        // example.)
        Value::String(text) if text.is_empty() => Some(field["placeholder"].as_str()
            .filter(|_| field["kind"] == "folder" || field["unit"].is_object()).unwrap_or("Empty").into()),
        Value::String(text) => Some(match field["unit"]["name"].as_str() {
            Some("%") => format!("{text}%"),
            Some(unit) => format!("{text} {unit}"),
            None => text.clone(),
        }),
        Value::Number(number) => {
            let bytes = field["unit"]["name"].as_str().is_some_and(|name| name.ends_with('B') || name == "bytes");
            Some(match number.as_f64() {
                Some(number) if bytes => kuvo_protocol::settings_pages::file_size(number as u64),
                _ => number.to_string(),
            })
        }
        _ => None,
    }
}

/// The computer a row says it's about, where its page has other computers' too.
pub(super) fn owner_of(row: &Value) -> Option<&str> {
    row["computer"]["name"].as_str().filter(|name| !name.is_empty())
}

fn says(mark: Mark) -> String {
    match mark {
        Mark::Does => "you can".into(),
        Mark::Requested => "asks the person unless they requested this change".into(),
        Mark::Asks => "asks the person".into(),
        Mark::Elsewhere(tool) => format!("use {tool}"),
        Mark::Never(_) => "person only".into(),
    }
}

/// Every action a row has: its own, its list's Add… and that menu's, and a sign-in's.
fn actions_of(row: &Value) -> Vec<&Value> {
    let mut actions: Vec<&Value> = Vec::new();
    let own = row["actions"].as_array().into_iter().flatten();
    let add = row.get("add").into_iter().flat_map(|add| match add["menu"].as_array() {
        Some(menu) => menu.iter().collect::<Vec<_>>(),
        None => vec![add],
    });
    for action in own.chain(add).chain(row["flow"]["actions"].as_array().into_iter().flatten()) {
        if !actions.iter().any(|each| each["id"] == action["id"]) {
            actions.push(action);
        }
    }
    actions
}

/// A row in lines: its id, title and value, what an agent may do, and the revision to send.
/// `whole`: also its choices, its form's fields and the whole of its text.
fn row_lines(seen: impl Into<Seen>, row: &Value, whole: bool, indent: &str) -> String {
    let seen = seen.into();
    let section = seen.section;
    let id = row["id"].as_str().unwrap_or_default();
    let mut out = format!("{indent}- {id}: {}", row["title"].as_str().filter(|title| !title.is_empty()).unwrap_or(title_of(section)));
    if let Some(computer) = owner_of(row) {
        let _ = write!(out, " · on {computer}");
    }
    let most = if whole { usize::MAX } else { SHORT };
    // (One with only actions says its size or count beside its title; its value is for its button.)
    if let Some(value) = value_words(row, &row["value"], most).filter(|_| row["kind"] != "actions") {
        let _ = write!(out, " = {value}");
    }
    let changes = row.get("can").is_some() && row["kind"] != "status" && row["kind"] != "actions";
    if changes {
        let _ = match why_not(row) {
            Some(why) => write!(out, " [can't be changed now: {why}]"),
            None => {
                let mark = judged(seen, id, None, None);
                let rule = if section == Section::Usage && mark == Mark::Requested && id.starts_with("cap-") {
                    "asks the person unless they requested a lower cap".into()
                } else { says(mark) };
                write!(out, " [{rule}] was={}", row["revision"].as_str().unwrap_or_default())
            }
        };
    }
    for key in ["aside", "words", "busy", "versionWords"] {
        if let Some(words) = row[key].as_str().filter(|_| row["kind"] != "choice" && !guarded(section)) {
            let _ = write!(out, " · {words}");
        }
    }
    if let Some(badge) = row["badge"]["words"].as_str() {
        let _ = write!(out, " · {badge}");
    }
    for words in [&row["line"], &row["notice"]["words"]].into_iter().filter_map(Value::as_str).filter(|words| !words.is_empty()) {
        // (A server's command, address and errors can hold a key.)
        if !guarded(section) {
            let _ = write!(out, "\n{indent}  {}", cut(words, most));
        }
    }
    for part in row["parts"].as_array().into_iter().flatten() {
        let _ = write!(out, "\n{indent}  {}: {}", part["title"].as_str().unwrap_or_default(), part["words"].as_str().unwrap_or_default());
        for inner in part["parts"].as_array().into_iter().flatten().filter(|_| whole) {
            let _ = write!(out, "\n{indent}    {}: {}", inner["title"].as_str().unwrap_or_default(), inner["words"].as_str().unwrap_or_default());
        }
    }
    if let Some(choices) = row["choices"].as_array() {
        if whole {
            let named = choices.iter().map(|each| value_words(row, &each["id"], SHORT).unwrap_or_default()).collect::<Vec<_>>();
            let _ = write!(out, "\n{indent}  choices: {}", named.join(", "));
        } else if changes && choices.len() <= 6 {
            let ids = choices.iter().filter_map(|each| each["id"].as_str()).collect::<Vec<_>>();
            let _ = write!(out, "\n{indent}  choices: {}", ids.join(", "));
        } else if changes {
            let _ = write!(out, "\n{indent}  {} choices: read this row to see them", choices.len());
        }
    }
    for action in actions_of(row) {
        let id_of = action["id"].as_str().unwrap_or_default();
        let _ = write!(out, "\n{indent}  action {id_of}: {}", action["title"].as_str().unwrap_or_default());
        let _ = match why_not(action) {
            Some(why) => write!(out, " [can't be done now: {why}]"),
            None => {
                let revision = kit::revision(row, Some(action)).as_str().unwrap_or_default();
                let mark = judged(seen, id, Some(id_of), Some(action));
                match mark {
                    Mark::Never(_) => write!(out, " [{}]", says(mark)),
                    _ => write!(out, " [{}] was={revision}", says(mark)),
                }
            }
        };
        let fields = action["form"]["fields"].as_array().into_iter().flatten();
        for field in fields.filter(|_| whole) {
            let _ = write!(out, "\n{indent}    values.{}: {}", field["id"].as_str().unwrap_or_default(), field["title"].as_str().unwrap_or_default());
            if secret(field) {
                out.push_str(" (only the person fills this in)");
            } else if guarded(section) && !matches!(field["kind"].as_str(), Some("switch" | "choice")) {
                out.push_str(if field["value"].as_str().is_none_or(str::is_empty) { " (empty)" } else { " (set; not shown, it can hold a key)" });
            } else if let Some(value) = value_words(field, &field["value"], usize::MAX) {
                let _ = write!(out, " = {value}");
            }
            if let Some(choices) = field["choices"].as_array() {
                let ids = choices.iter().filter_map(|each| each["id"].as_str()).collect::<Vec<_>>();
                let _ = write!(out, " · choices: {}", ids.join(", "));
            }
        }
    }
    out
}

/// A page in lines; with `words`, only the rows they're found in.
fn page_lines(seen: impl Into<Seen>, page: &Value, words: &[String]) -> String {
    let seen = seen.into();
    let section = seen.section;
    let mut out = String::new();
    let (mut said, mut more) = (0, 0);
    let found = |row: &Value| {
        // (Only in what's said of it: a match in a line that isn't would tell what's in it.)
        let line = row["line"].as_str().filter(|_| !guarded(section)).unwrap_or_default();
        let text = format!("{} {} {line}", row["id"].as_str().unwrap_or_default(), row["title"].as_str().unwrap_or_default()).to_lowercase();
        words.iter().all(|word| text.contains(word.as_str()))
    };
    for note in page["notes"].as_array().into_iter().flatten() {
        let _ = write!(out, "\n{}", note["words"].as_str().unwrap_or_default());
    }
    for group in page["groups"].as_array().into_iter().flatten() {
        let mut lines = String::new();
        for row in group["rows"].as_array().into_iter().flatten() {
            let mut items = Vec::new();
            for item in row["items"].as_array().into_iter().flatten().filter(|item| found(item)) {
                if said < ROWS { said += 1; items.push(row_lines(seen, item, false, "  ")); } else { more += 1; }
            }
            if !items.is_empty() || found(row) {
                said += 1;
                let _ = write!(lines, "\n{}", row_lines(seen, row, false, ""));
                for item in items {
                    let _ = write!(lines, "\n{item}");
                }
            }
        }
        if !lines.is_empty() {
            if let Some(title) = group["title"].as_str().filter(|title| !title.is_empty()) {
                let _ = write!(out, "\n{title}");
            }
            out.push_str(&lines);
        }
    }
    if more > 0 {
        let _ = write!(out, "\n{more} more: give words in find to narrow them.");
    }
    if out.contains("Measuring…") {
        out.push_str("\nStill measuring: read this page again in a moment for the rest.");
    }
    if said == 0 && !words.is_empty() {
        out.push_str("\nNothing on this page has those words.");
    }
    out
}

impl AgentSettings {
    pub(super) fn new(settings: Arc<Settings>, app: AppSettings) -> Self {
        Self { settings, app, dispatcher: Arc::default(), others: Arc::default() }
    }

    /// The routes the pages read and change things through, once they're all there.
    pub fn attach(&self, dispatcher: &Dispatcher) {
        let _ = self.dispatcher.set(dispatcher.downgrade());
    }

    /// Pages are read as this computer describes them to another's app; a change the person said
    /// yes to is made as their own request (`person`).
    pub(super) fn context(&self, person: Option<DispatchRequest>) -> Result<Context, String> {
        let dispatcher = self.dispatcher.get().and_then(WeakDispatcher::upgrade).ok_or("Kuvo is still starting. Try again in a moment.")?;
        let mut ctx = Context::with_request(self.settings.clone(), dispatcher, DispatchRequest {
            method: Method::GET,
            path: "kuvo/settings".into(),
            headers: Default::default(),
            body: Default::default(),
            caller: kuvo_server::Caller::Local(kuvo_server::Transport::Http { origin: kuvo_server::LocalOrigin::Direct, internal: false }),
        }, CancellationToken::new());
        ctx.for_agent = true;
        ctx.person = person;
        Ok(ctx)
    }

    /// What `settings_read` answers.
    pub async fn read(&self, args: &serde_json::Map<String, Value>) -> Result<String, String> {
        self.read_for(args, false).await
    }

    /// `other`: for an agent on another of the person's computers.
    pub(super) async fn read_for(&self, args: &serde_json::Map<String, Value>, other: bool) -> Result<String, String> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let ctx = self.context(None)?;
        let words = search::words(text("find").unwrap_or_default());
        let Some(page) = text("page") else {
            if text("row").is_some() || args.get("refresh") == Some(&json!(true)) {
                return Err("Say which page.".into());
            }
            return Ok(if words.is_empty() { self.pages(&ctx).await } else { self.found(&ctx, &words).await });
        };
        if is_app(page) {
            return self.read_app(args).await;
        }
        let section = named(page)?;
        let seen = Seen { section, other };
        let mut note = "";
        if args.get("refresh") == Some(&json!(true)) {
            match section {
                Section::Models | Section::Agents | Section::NewSessions => {
                    ctx.settings.engine.refresh_settings_models(true).await;
                    note = "\nThe agents' model lists were read again.";
                }
                Section::Storage => {
                    ctx.settings.measurement.read(&ctx.settings.home, true);
                    note = "\nBeing measured again: read it once more in a moment.";
                }
                _ => note = "\nNothing to refresh here: this is how it is now.",
            }
        }
        let read = ctx.read(section).await;
        let head = format!("{} on {} (page {}){}{note}", title_of(section), pages::computer_title(&ctx).await, section.id(), drawn_on(section));
        match text("row") {
            None => Ok(format!("{head}{}", page_lines(seen, &read, &words))),
            Some(id) => {
                let row = find_row(&read, id).ok_or_else(|| format!("{} has no row {id} now. Read the page for its rows.", title_of(section)))?;
                Ok(format!("{head}\n{}", row_lines(seen, row, true, "")))
            }
        }
    }

    async fn pages(&self, ctx: &Context) -> String {
        let mut out = format!("Settings on {}. Read one by its page, or find a setting by words.", pages::computer_title(ctx).await);
        for section in listed() {
            let line = sections::described(section.id()).map_or("", |each| each.line);
            let _ = write!(out, "\n- {}: {} · {line}{}", section.id(), title_of(section), drawn_on(section));
        }
        out.push_str(&Self::app_line());
        out
    }

    async fn found(&self, ctx: &Context, words: &[String]) -> String {
        let found = search::found(ctx, &pages::sections(ctx).await, &words.join(" ")).await;
        let app = Self::app_found(words);
        if found.is_empty() && app.is_empty() {
            return "No setting here has those words. Without find, settings_read lists the pages.".into();
        }
        let mut out = found.iter().fold("Found (read one by its page and row):".to_owned(), |mut out, each| {
            let _ = write!(out, "\n- page {}", each["section"].as_str().unwrap_or_default());
            if let Some(row) = each["row"].as_str() {
                let _ = write!(out, ", row {row}");
            }
            let _ = write!(out, ": {}", each["title"].as_str().unwrap_or_default());
            if let Some(line) = each["line"].as_str() {
                let _ = write!(out, " · {}", cut(line, SHORT));
            }
            out
        });
        for each in app {
            let _ = write!(out, "\n- {each}");
        }
        out
    }

    /// What `settings_change` does: the change itself, a refusal, or what to ask the person.
    pub fn change<'a>(&'a self, args: &'a serde_json::Map<String, Value>) -> Later<'a, Asked> {
        self.change_for(args, false)
    }

    // (On the heap, here and in `done`: under a tool's call, reading and changing a page is deep.)
    pub(super) fn change_for<'a>(&'a self, args: &'a serde_json::Map<String, Value>, other: bool) -> Later<'a, Asked> {
        Box::pin(async move { self.asked(args, other, false).await.unwrap_or_else(Asked::Refused) })
    }

    /// Only the computer with the conversation can verify the person's message.
    pub fn requested_change<'a>(&'a self, args: &'a serde_json::Map<String, Value>) -> Later<'a, Asked> {
        Box::pin(async move { self.asked(args, false, true).await.unwrap_or_else(Asked::Refused) })
    }

    async fn asked(&self, args: &serde_json::Map<String, Value>, other: bool, direct: bool) -> Result<Asked, String> {
        let text = |key: &str| args.get(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty());
        let none = Value::Null;
        if text("page").is_some_and(is_app) {
            return self.change_app(args).await.map(|did| Asked::Done(Box::new(did)));
        }
        let given = Given {
            section: named(text("page").ok_or("Say which page.")?)?,
            row: text("row").ok_or("Say which row.")?,
            action: text("action"),
            value: args.get("value").unwrap_or(&none),
            values: args.get("values").unwrap_or(&none),
        };
        let section = given.section;
        let seen = Seen { section, other };
        // (What's never an agent's is refused before anything is read, whatever else it sent.)
        match judged(seen, given.row, given.action, None) {
            Mark::Never(why) => return Err(why.into()),
            Mark::Elsewhere(tool) => return Err(format!("That's done with another tool: {tool}. Nothing was changed.")),
            Mark::Does | Mark::Requested | Mark::Asks => {}
        }
        if given.action.is_none() && given.value.is_null() {
            return Err("Give the row's new value, or the action to do.".into());
        }
        let was = text("was").ok_or("Send was, the revision settings_read gave with it.")?;
        let ctx = self.context(None)?;
        let page = ctx.read(section).await;
        let row = find_row(&page, given.row).ok_or_else(|| format!("{} has no row {} now. Read the page for its rows.", title_of(section), given.row))?;
        let action = given.action.map(|id| find_action(row, id).ok_or_else(|| format!("{} has no action {id} now.", row["title"].as_str().unwrap_or(given.row)))).transpose()?;
        if !still_as_read(row, given.action, &json!(was)) {
            return Err(format!("It has changed since you read it. Now:\n{}", row_lines(seen, row, true, "")));
        }
        let (given_values, filled_in) = self.fits(&ctx, &given, row, action).await?;
        // (What service_add reads and shows by itself has that one way in.)
        if section == Section::Mcp && given.action == Some("add") {
            let public = || given_values["url"].as_str().and_then(|url| url::Url::parse(url).ok()).is_some_and(|url| crate::skills::web::allowed(&url));
            if given_values["runs"] == "local" || public() { return Err("Add a command, or a public https address, with service_add. Here you add only a server on the user's own computer or network.".into()); }
        }
        let mark = judged(seen, given.row, given.action, action);
        let warns = given.value.as_f64().zip(row["confirmBelow"]["value"].as_f64()).is_some_and(|(value, limit)| value < limit);
        match mark {
            Mark::Never(why) | Mark::Elsewhere(why) => Err(why.into()),
            Mark::Requested if direct && !warns && row.get("confirm").is_none() && !row["value"].is_null()
                && (section != Section::Usage || model_settings::lowers_cap(&ctx, row, given.value).await)
                && (section != Section::Instructions || row["value"].as_str().is_some_and(|old| old.chars().count() <= 20_000)) =>
                self.done(ctx, &given, row, action, filled_in, was).await.map(|did| Asked::Done(Box::new(did))),
            Mark::Does if !warns => self.done(ctx, &given, row, action, filled_in, was).await.map(|did| Asked::Done(Box::new(did))),
            _ => {
                let title = heading(section, &page, row, action);
                Ok(Asked::Card(Box::new(Wanted {
                    section: section.id().into(),
                    row: given.row.into(),
                    action: given.action.map(str::to_owned),
                    value: given.value.clone(),
                    values: given_values,
                    title,
                    asked: action.and_then(what_it_asks).map(str::to_owned),
                })))
            }
        }
    }

    /// Whether the control takes what's given now. Its form's values given, as they'd be saved, and
    /// the whole form filled in with them: what the agent didn't give stays as the form has it.
    async fn fits(&self, ctx: &Context, given: &Given<'_>, row: &Value, action: Option<&Value>) -> Result<(Value, Value), String> {
        let Some(action) = action else {
            if row.get("can").is_none() || matches!(row["kind"].as_str(), Some("status" | "actions" | "list")) {
                return Err("That isn't something to change: it has only what its actions do.".into());
            }
            if let Some(why) = why_not(row) {
                return Err(why.into());
            }
            if secret(row) {
                return Err(KEYS.into());
            }
            let rule: Rule = serde_json::from_value(row.clone()).map_err(|error| error.to_string())?;
            rule.fits(given.value).map_err(str::to_owned)?;
            if *given.value == row["value"] {
                return Err("It's already so. Nothing was changed.".into());
            }
            keyless(given.value)?;
            return Ok((Value::Null, Value::Null));
        };
        if ["opens", "sheet", "copies", "accountAction"].iter().any(|key| action.get(key).is_some()) {
            return Err(format!("Only the person does that, in the app: Settings › {} › {}.", place(given.section, given.row), action["title"].as_str().unwrap_or_default()));
        }
        if let Some(why) = why_not(action).or_else(|| action["id"].as_str().and_then(|id| kit::why_not_its_menu(row, id))) {
            return Err(why.into());
        }
        let Some(fields) = action["form"]["fields"].as_array() else {
            return if given.values.is_null() { Ok((Value::Null, Value::Null)) } else { Err("That has no form: leave out values.".into()) };
        };
        let values = filled(fields, given.values)?;
        let checked = pages::check(ctx, given.section, row, action, &values).await;
        if checked["ready"] != true {
            let fields = checked["fields"].as_array().map(Vec::as_slice).unwrap_or_default();
            let warns = fields.iter().any(|field| field["tone"] == "warning");
            let words = fields.iter().filter(|field| if warns { field["tone"] == "warning" } else { field["tone"] != "good" }).filter_map(|field| field["words"].as_str()).collect::<Vec<_>>();
            return Err(if words.is_empty() { "Fill in what its form needs: read the row for its fields.".into() } else { words.join(" ") });
        }
        // (A name or an address its page saves another way is shown and kept that way.)
        let mut given = given.values.clone();
        for (id, saved) in checked["saves"].as_object().into_iter().flatten().filter(|(_, saved)| saved.is_string()) {
            if let Some(value) = given.get_mut(id) {
                *value = saved.clone();
            }
        }
        let values = filled(fields, &given)?;
        Ok((given, values))
    }

    fn done<'a>(&'a self, ctx: Context, given: &'a Given<'a>, row: &'a Value, action: Option<&'a Value>, values: Value, was: &'a str) -> Later<'a, Result<Did, String>> {
        Box::pin(async move {
            let section = given.section;
            let plain = |told: String| Did { told, step: None };
            let place = place_of(&ctx, section).await;
            let mut body = json!({"was": was});
            match action {
                None => body["value"] = given.value.clone(),
                Some(_) if !values.is_null() => body["values"] = values,
                Some(_) => {}
            }
            let page = mutate(ctx, section, given.row.into(), given.action.map(str::to_owned), body).await;
            let page = match page {
                Ok(page) => page,
                Err(refusal) => return match sent(refusal).await {
                    Ok(words) => Ok(plain(format!("{}: {words} Tell the user. Read it again later to see how it is; don't change it again before that.", heading(section, &Value::Null, row, action)))),
                    Err(refusal) => Err(pages::said(refusal, "It couldn't be changed.").await),
                },
            };
            let after = find_row(&page, given.row);
            let title = heading(section, &page, row, action);
            let back = |before: Value, set: Value| Back { section: section.id().into(), row: given.row.into(), action: given.action.map(str::to_owned), before, set };
            if let Some(action) = action {
                let now = after.map(|row| format!(" Now:\n{}", row_lines(section, row, false, ""))).unwrap_or_default();
                // (Only what it was called can be put back: a form that says one thing.)
                let step = (given.action == Some("rename")).then(|| named_before(action, given.values)).flatten().map(|(before, set, words)| Step {
                    title: heading(section, &page, row, None),
                    words: format!("Renamed to {words}{place}"),
                    back: back(before, set),
                });
                return Ok(Did { told: format!("Done: {title}.{}{now}", if step.is_some() { SEES } else { "" }), step });
            }
            let words = |row: &Value| value_words(row, &row["value"], usize::MAX).unwrap_or_else(|| "not set".into());
            // (What it is now is what the page says, never what was asked for.)
            let Some(after) = after else {
                return Ok(plain(format!("{title}: changed; it was {}. The page doesn't show it now.", words(row))));
            };
            let step = Step { title: title.clone(), words: format!("{}{place}", changed_to(after)), back: back(row["value"].clone(), after["value"].clone()) };
            Ok(Did {
                told: format!(
                    "{title}: it was {}, and is now {}.{SEES} To put it back yourself, send value {} with was={}.",
                    words(row), words(after), row["value"], after["revision"].as_str().unwrap_or_default(),
                ),
                step: Some(step),
            })
        })
    }

    /// Puts back what `done` changed, where it's still as that left it. The words of what it is now,
    /// and whether that changed anything: it can be so already. `other`: for a line in a conversation
    /// on another computer. Only what an agent may do by itself.
    pub(super) async fn put_back(&self, back: &Back, other: bool) -> Result<(String, bool), Refusal> {
        if back.section == app::PAGE {
            return self.put_app_back(back).await;
        }
        let gone = || refused(StatusCode::NOT_FOUND, "That isn’t in Settings any more.");
        let ctx = self.context(None).map_err(|why| refused(StatusCode::SERVICE_UNAVAILABLE, why))?;
        let section = Section::parse(&back.section).map_err(|_| gone())?;
        let page = ctx.read(section).await;
        let row = find_row(&page, &back.row).ok_or_else(gone)?;
        let action = match &back.action {
            Some(id) => Some(find_action(row, id).ok_or_else(gone)?),
            None => None,
        };
        if !back.may(Seen { section, other }, action) {
            return Err(refused(StatusCode::FORBIDDEN, "Undo can’t change this one. Change it in Settings."));
        }
        let mut body = json!({ "was": kit::revision(row, action) });
        let since = match action {
            None => {
                body["value"] = back.before.clone();
                if row["value"] == back.before { return Ok(("Put back as it was".into(), false)); }
                row["value"] != back.set
            }
            Some(action) => {
                let fields = action["form"]["fields"].as_array().map(Vec::as_slice).unwrap_or_default();
                body["values"] = filled(fields, &back.before).map_err(bad)?;
                let is = |values: &Value| values.as_object().is_some_and(|values| values.iter().all(|(id, value)| fields.iter().any(|field| field["id"] == *id && field["value"] == *value)));
                if is(&back.before) { return Ok(("Put back as it was".into(), false)); }
                !is(&back.set)
            }
        };
        if since {
            return Err(refused(StatusCode::CONFLICT, "It’s been changed again since, so it stays as it is."));
        }
        let after = mutate(ctx, section, back.row.clone(), back.action.clone(), body).await?;
        let words = match (&back.action, find_row(&after, &back.row)) {
            (None, Some(row)) => person_words(row, &row["value"]).filter(|now| short(now)).map(|now| format!("Back to {now}")),
            _ => None,
        };
        Ok((words.unwrap_or_else(|| "Put back as it was".into()), true))
    }
}

/// Said to an agent of what has its line in the conversation.
pub(super) const SEES: &str = " The user sees that here, with Undo.";

impl Did {
    /// The same, for an agent in whose conversation the person sees no line of it.
    pub fn told_unseen(&self) -> String {
        self.told.replace(SEES, " The user doesn't see that by themselves: say in your result what you changed.")
    }
}

fn short(words: &str) -> bool {
    words.chars().count() <= 60 && !words.contains('\n')
}

/// What a row was changed to, in its line in the conversation.
pub(super) fn changed_to(row: &Value) -> String {
    match &row["value"] {
        Value::Bool(true) => "Turned on".into(),
        Value::Bool(false) => "Turned off".into(),
        value => person_words(row, value).filter(|now| short(now)).map_or_else(|| "Changed".into(), |now| format!("Changed to {now}")),
    }
}

/// " on Lab", for a page of the computer itself; none for what counts on all of them.
async fn place_of(ctx: &Context, section: Section) -> String {
    match sections::described(section.id()).and_then(|each| each.tab) {
        Some(_) => format!(" on {}", pages::computer_title(ctx).await),
        None => String::new(),
    }
}

/// What a form's one text was and is, as its action takes them.
fn named_before(action: &Value, given: &Value) -> Option<(Value, Value, String)> {
    let [(id, set)] = given.as_object()?.iter().collect::<Vec<_>>()[..] else { return None };
    let before = action["form"]["fields"].as_array()?.iter().find(|field| field["id"] == *id)?.get("value")?;
    Some((json!({ id: before }), json!({ id: set }), set.as_str().filter(|words| short(words) && !words.is_empty())?.to_owned()))
}

/// The words of a change that went to another computer, which hasn't said it's made (`sent`): it
/// may be, or will be, so it's neither refused nor done. Anything else is the refusal it was.
pub(super) async fn sent(refusal: Refusal) -> Result<String, Refusal> {
    let reply = refusal.reply();
    let status = reply.status;
    let bytes = reply.body.collect().await.map_err(|error| refused(StatusCode::BAD_GATEWAY, error.to_string()))?.to_bytes();
    let value: Value = serde_json::from_slice(&bytes).unwrap_or_default();
    match value["message"].as_str().filter(|_| value["sent"] == true) {
        Some(words) => Ok(words.to_owned()),
        None => Err(Refusal::json(status, value)),
    }
}

const KEYS: &str = "Kuvo takes no keys or passwords from an agent: the person fills that in themselves, on its page in Settings. Leave it out.";

/// Refused where a text holds what looks like a key: a card, its record and a chat aren't for one.
fn keyless(value: &Value) -> Result<(), String> {
    match value {
        Value::String(text) if kuvo_agents::redact_credentials(text) != *text => Err(KEYS.into()),
        Value::Array(each) => each.iter().try_for_each(keyless),
        Value::Object(each) => each.values().try_for_each(keyless),
        _ => Ok(()),
    }
}

/// A form's values as it has them, with those `given`: each one its field takes, and one it uses.
pub(super) fn filled(fields: &[Value], given: &Value) -> Result<Value, String> {
    let mut values: serde_json::Map<String, Value> = fields.iter().filter_map(|field| Some((field["id"].as_str()?.to_owned(), field.get("value")?.clone()))).collect();
    let given = match given {
        Value::Null => return Ok(Value::Object(values)),
        Value::Object(given) => given,
        _ => return Err("Give values as an object, by its fields' ids.".into()),
    };
    for (id, value) in given {
        let field = fields.iter().find(|field| field["id"] == *id)
            .ok_or_else(|| format!("Its form has no {id}. It has: {}.", fields.iter().filter_map(|field| field["id"].as_str()).collect::<Vec<_>>().join(", ")))?;
        if secret(field) {
            return Err(KEYS.into());
        }
        if let Some(why) = why_not(field) {
            return Err(why.into());
        }
        let title = field["title"].as_str().unwrap_or(id);
        let rule: Rule = serde_json::from_value(field.clone()).map_err(|error| error.to_string())?;
        rule.fits(value).map_err(|why| format!("{title} ({id}): {why}"))?;
        keyless(value)?;
        values.insert(id.clone(), value.clone());
    }
    // (One the form hides beside the others isn't saved, so a card can't show it as if it were.)
    for field in fields.iter().filter(|field| field["id"].as_str().is_some_and(|id| given.contains_key(id))) {
        let (Some(by), Some(is)) = (field["shown"]["field"].as_str(), field["shown"]["is"].as_array()) else { continue };
        if !is.contains(values.get(by).unwrap_or(&Value::Null)) {
            return Err(format!("{} isn't used with {by} as it is. It needs {by} to be {}.", field["id"].as_str().unwrap_or_default(), json!(is)));
        }
    }
    Ok(Value::Object(values))
}

/// What a control is called away from its page: "Git › Branch prefix", "Storage › Logs › Delete…".
pub(super) fn heading(section: Section, page: &Value, row: &Value, action: Option<&Value>) -> String {
    let in_group = || page["groups"].as_array().into_iter().flatten()
        .find(|group| group["rows"].as_array().is_some_and(|rows| rows.iter().any(|each| each["id"] == row["id"])))
        .and_then(|group| group["title"].as_str());
    let own = row["title"].as_str().filter(|title| !title.is_empty());
    let place = place(section, row["id"].as_str().unwrap_or_default());
    // (An account's caps are named by their window: whose they are is their card's title.)
    let own = match (row["id"].as_str().is_some_and(|id| id.starts_with("cap-account-")), own, in_group()) {
        (true, Some(own), Some(account)) => Some(format!("{account} › {own}")),
        (_, own, group) => own.or(group).map(str::to_owned),
    };
    [Some(place.to_owned()), own.filter(|own| own != place), action.and_then(|action| action["title"].as_str()).map(str::to_owned)]
        .into_iter().flatten().collect::<Vec<_>>().join(" › ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setting_is_named_as_the_person_finds_it() {
        let named = |section, id: &str, title: &str| heading(section, &Value::Null, &json!({ "id": id, "title": title }), None);
        assert_eq!(named(Section::NewSessions, "branch-prefix", "Branch names start with"), "Sessions › Branch names start with");
        assert_eq!(named(Section::Clock, "time-zone", "Time zone"), "General › Time zone");
        assert_eq!((named(Section::Browser, "search-engine", "Search engine"), named(Section::Browser, "offers", "Offer")), ("General › Search engine".into(), "Vault › Offer".into()));
        assert_eq!((drawn_on(Section::Storage), drawn_on(Section::Clock)), (String::new(), " (the user finds it in Settings › General)".into()));
    }

    #[test]
    fn undo_puts_back_only_what_an_agent_changes_without_asking() {
        let may = |section: Section, row: &str, other| Back { section: section.id().into(), row: row.into(), action: None, before: Value::Null, set: Value::Null }.may(Seen { section, other }, None);
        assert!(may(Section::NewSessions, "branch-prefix", false) && may(Section::NewSessions, "branch-prefix", true));
        assert!(!may(Section::Storage, "worktrees-folder", true) && !may(Section::Permissions, "start", true) && !may(Section::Computer, "other-computers", true));
    }

    #[test]
    fn a_change_nobody_sees_a_line_of_is_for_its_agent_to_say() {
        let did = Did { told: format!("It is now on.{SEES}"), step: None };
        assert!(did.told_unseen().starts_with("It is now on. The user doesn't see that"));
    }

    fn marked(mark: impl Fn(Mark) -> bool) -> Vec<String> {
        Section::ALL.into_iter().flat_map(|section| pages::marks(section).iter().filter(|each| mark(each.mark))
            .map(move |each| format!("{}/{}{}", section.id(), each.row, each.action.map(|action| format!("/{action}")).unwrap_or_default()))).collect()
    }

    /// All an agent does without asking. Each is easy to put back and harmless; one more is the
    /// person's to decide, not a change to make in passing.
    #[test]
    fn only_these_are_done_without_asking() {
        assert_eq!(marked(|mark| mark == Mark::Does), [
            "clock/time-zone",
            "activity/activity-*",
            "conversations/compaction-bots",
            "conversations/compaction-sessions",
            "browser/search-engine",
            "browser/offers",
            "computer/keep-awake",
            "storage/deleted-downloads/undo",
            "archived/session-*/unarchive",
            "new-sessions/new-model",
            "new-sessions/thinking",
            "new-sessions/branch-prefix",
            "accounts/*/checkUpdates",
            "accounts/*/rename",
            "models/subagent-model",
            "models/subagent-thinking",
            "usage/underTenPercent",
        ]);
    }

    #[test]
    fn these_values_have_an_undo_for_a_verified_request_here() {
        for (section, row) in [
            (Section::Instructions, "instructions"), (Section::Storage, "worktrees-folder"),
            (Section::Worktrees, "projects-folder"), (Section::Models, "suggestion-model"),
            (Section::Models, "suggestion-thinking"), (Section::Models, "suggest-bots"),
            (Section::Usage, "cap-default-weekly"), (Section::Usage, "cap-account-claude:session"),
            (Section::Away, "keep-awake:studio"),
        ] {
            assert_eq!(judged(section, row, None, None), Mark::Requested);
            assert_eq!(judged(Seen { section, other: true }, row, None, None), Mark::Asks);
        }
    }

    #[test]
    fn what_gives_power_deletes_or_interrupts_asks_and_secrets_money_and_the_way_in_are_never_an_agents() {
        for (section, row, action) in [
            (Section::Permissions, "start", None),
            (Section::Permissions, "start:devbox", None),
            (Section::Permissions, "different", Some("on-devbox")),
            (Section::Permissions, "add", Some("add")),
            (Section::Computer, "other-computers", None),
            (Section::Permissions, "rule-c2hlbGw", None),
            (Section::Updates, "kuvo-versions", None),
            (Section::Updates, "agent-versions", None),
            (Section::Updates, "agent-codex", Some("update")),
            (Section::Updates, "kuvo", Some("look")),
            (Section::Storage, "worktrees-done", Some("put-away")),
            (Section::Storage, "worktrees-in-use", Some("put-away")),
            (Section::Storage, "worktrees-alone", Some("put-back")),
            (Section::Storage, "old-sessions", Some("delete")),
            (Section::Storage, "older-copies", Some("clear")),
            (Section::Archived, "delete-all", Some("delete-all")),
            (Section::Archived, "session-ses_a", Some("delete")),
            (Section::Agents, "agents", Some("add")),
            (Section::Agents, "claude-code", Some("import")),
            (Section::Mcp, "servers", Some("add")),
            (Section::Skills, "places", Some("add")),
            (Section::Accounts, "agents-updates", Some("updateAll")),
            (Section::Accounts, "account-agents-codex-cli", Some("signOut")),
        ] {
            assert_eq!(judged(section, row, action, None), Mark::Asks, "{}/{row}/{action:?}", section.id());
        }
        for (section, row, action) in [
            (Section::Advanced, "logs-folder", Some("show")),
            (Section::Computer, "state", Some("stop")),
            (Section::Computer, "devices", None),
            (Section::Computer, "remove-kuvo", Some("remove-kuvo")),
            (Section::Computer, "cancel-sandbox", Some("cancel-sandbox")),
            (Section::Accounts, "account-agents-codex-cli", Some("signIn")),
            (Section::Accounts, "account-agents-codex-cli", Some("signInAgain")),
            (Section::Accounts, "account-agents-codex-cli", Some("addAnother")),
            (Section::Mcp, "server-notes", Some("sign-in")),
            (Section::Vault, "items", Some("add")),
            (Section::Vault, "pause", None),
            (Section::Vault, "anything-new", Some("anything")),
        ] {
            assert!(matches!(judged(section, row, action, None), Mark::Never(_)), "{}/{row}/{action:?}", section.id());
        }
    }

    /// What a computer's page has no row for is still said to an agent reading it, by the names it's
    /// refused by, with where the person does it.
    #[test]
    fn an_agent_reads_what_only_the_person_does_with_a_computer_and_where() {
        // (Remove Kuvo is a row of the page itself; a rented computer is cancelled instead.)
        for rented in [false, true] {
            let page = json!({"groups":[kuvo_protocol::settings_pages::computer::persons(rented)]});
            let said = page_lines(Section::Computer, &page, &[]);
            assert!(!said.contains("remove-kuvo") && said.contains("cancel-sandbox") == rented, "{said}");
            let cancel = rented.then_some(("cancel-sandbox", "cancel-sandbox"));
            for (row, action) in [("state", "stop"), ("devices", "add")].into_iter().chain(cancel) {
                let Mark::Never(why) = judged(Section::Computer, row, Some(action), None) else { panic!("{row}/{action}") };
                assert!(said.contains(&format!("- {row}: ")) && said.contains(why), "{said}");
                assert!(said.lines().any(|line| line.contains(&format!("action {action}: ")) && line.ends_with("[person only]")), "{said}");
            }
        }
    }

    #[test]
    fn a_row_or_action_nobody_marked_asks_and_so_does_a_marked_one_that_warns() {
        for section in listed() {
            assert_eq!(judged(section, "made-tomorrow", None, None), Mark::Asks, "{}", section.id());
            assert_eq!(judged(section, "made-tomorrow", Some("made-tomorrow"), None), Mark::Asks, "{}", section.id());
        }
        let plain = json!({"id":"undo","title":"Undo"});
        assert_eq!(judged(Section::Storage, "deleted-downloads", Some("undo"), Some(&plain)), Mark::Does);
        for warns in [json!({"id":"undo","confirm":{"title":"Sure?"}}), json!({"id":"undo","style":"destructive"}), json!({"id":"undo","sheet":"x"})] {
            assert_eq!(judged(Section::Storage, "deleted-downloads", Some("undo"), Some(&warns)), Mark::Asks, "{warns}");
        }
    }

    #[test]
    fn an_empty_value_is_said_as_empty_or_as_what_is_used_then_never_as_an_example() {
        let words = |field: Value| person_words(&field, &json!("")).unwrap();
        assert_eq!(words(json!({"kind":"text","placeholder":"Answer in Turkish."})), "Empty");
        assert_eq!(words(json!({"kind":"lines"})), "Empty");
        assert_eq!(words(json!({"kind":"folder","placeholder":"~/kuvo/worktrees"})), "~/kuvo/worktrees");
        for row in crate::usage::caps::rows("cap-default-", &Default::default(), None, &json!(true), &Value::Null) {
            assert_eq!(words(row), "Off");
        }
    }

    #[test]
    fn a_forms_secrets_are_neither_said_nor_taken() {
        let row = json!({"id":"server-notes","title":"notes","kind":"switch","value":true,"can":true,"revision":"r1","line":"notes --api-key hidden-one","notice":{"words":"hidden-one refused"},
            "actions":[{"id":"edit","title":"Edit…","form":{"revision":"r2","fields":[
                {"id":"command","title":"Command","kind":"lines","value":"notes --api-key hidden-one"},
                {"id":"environment","title":"Environment","kind":"pairs","value":[{"key":"A","value":"hidden-one"}]},
                {"id":"oauth","title":"Sign in","kind":"switch","value":true}]}}]});
        let said = row_lines(Section::Mcp, &row, true, "");
        assert!(!said.contains("hidden-one"), "{said}");
        assert!(said.contains("values.oauth: Sign in = true") && said.contains("[asks the person] was=r2"), "{said}");
        let fields = row["actions"][0]["form"]["fields"].as_array().unwrap();
        let kept = filled(fields, &json!({"oauth":false})).unwrap();
        assert_eq!((&kept["oauth"], &kept["environment"][0]["value"]), (&json!(false), &json!("hidden-one")), "what it isn't told of stays");
        assert_eq!(filled(fields, &json!({"environment":[]})), Err(KEYS.into()));
        assert_eq!(filled(fields, &json!({"command":"notes --api-key another"})), Err(KEYS.into()));
        assert!(filled(fields, &json!({"nothing":1})).unwrap_err().contains("It has: command, environment, oauth."));
    }
}
