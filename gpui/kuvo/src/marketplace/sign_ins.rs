//! An integration signed in on each computer (#5457). Each computer keeps its own sign-in, so the
//! integration's page has a row for each, with the box's words for where it stands and the box's
//! actions for what can be done there. Signing in on several walks them one at a time (#5571). The
//! box says every word of status, every action, the ticks and the walk's steps (`signIns`,
//! `signedIn`, `pick`, `checklistActions`); this keeps where that is and sends what you do, and
//! `integration` draws the page around it.

use super::*;
use kuvo_box::marketplace::{Current, SavedToken, SignInAll, SignInRow, SignInStep};
use kuvo_ui::small::Checkbox;

/// What the open integration's page holds beyond its details.
#[derive(Default)]
pub(super) struct Checklist {
    /// Added, or connected, on this page: it says so.
    pub just_added: bool,
    /// The ticks changed from the box's (computer → ticked).
    pub ticks: HashMap<String, bool>,
    /// The last walk finished: the box's words for it, and whether every computer picked is in.
    pub done: Option<(String, bool)>,
    /// The computer a single sign-in is for, while its page is open.
    pub signing_on: Option<String>,
    /// Sign In on All, while it goes through the computers.
    pub all: Option<AllRun>,
    /// A token being typed on one computer's row.
    pub token: Option<TokenAsk>,
    /// A token integration's one field, where the box has the sheet pick computers (#5571): pasted
    /// once, checked, then saved on each computer ticked. It stays only in this masked field until
    /// every computer ticked has it, or the sheet closes (it's never written anywhere).
    pub token_field: Option<Entity<TextField>>,
    /// The token being checked with the service, before it's saved anywhere.
    pub checking: bool,
    /// What the box said of the token's check (refused, or couldn't be checked), under the field.
    pub token_problem: Option<String>,
    /// The token being saved on the computers ticked, and the box's words for it.
    pub saving: Option<Vec<String>>,
    pub saving_words: Option<String>,
    /// What each computer said of the last save, in the box's words (by computer).
    pub saved: HashMap<String, SavedToken>,
    /// The name being changed.
    pub rename: Option<Entity<TextField>>,
    /// Remove asked: where it goes (the scope picked).
    pub removing: Option<String>,
    /// What to do once the details are read (a shot's state).
    pub begin: Begin,
    /// Signed in, and being read again: what it was waiting for goes when the answer is there.
    pub finishing: bool,
    /// Being turned off or on: where, and which.
    pub switching: Option<Switching>,
    /// The computer that couldn't be, and the box's words for why.
    pub switch_failed: Option<(String, String)>,
    /// The row it was opened for (#5638) is still to be scrolled into view, as it's first drawn.
    pub reveal: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Checklist {
    /// Something here is under way, or typed and not sent.
    pub(super) fn half_done(&self, cx: &App) -> bool {
        self.all.is_some()
            || self.checking
            || self.saving.is_some()
            || self.switching.is_some()
            || self.rename.is_some()
            || [self.token.as_ref().map(|token| &token.field), self.token_field.as_ref()].into_iter().flatten().any(|field| !field.read(cx).text().is_empty())
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Switching {
    /// The computer whose row shows it (none: the page's top does).
    pub at: Option<String>,
    pub on: bool,
}

impl Switching {
    pub(super) fn words(&self) -> &'static str {
        if self.on { "Turning on…" } else { "Turning off…" }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Begin {
    #[default]
    Nothing,
    /// For a shot: Sign In on All, as pressed.
    #[cfg(feature = "stand-in")]
    All,
    /// For a shot: the token form of this computer's row.
    #[cfg(feature = "stand-in")]
    Token,
    /// For a shot: the name being changed.
    #[cfg(feature = "stand-in")]
    Rename,
    /// From Connect on its row, or on what a link led to: connecting starts at once.
    Connect,
    /// From the row's button (#5571): with one computer, its sign-in starts; with several, the
    /// missing ones are ticked to go.
    Pick,
    /// A shot's token sheet: a token pasted in, and then saving, or saved.
    #[cfg(feature = "stand-in")]
    Pasted(Pasted),
}

#[cfg(feature = "stand-in")]
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Pasted {
    Ticked,
    /// Being checked with the service (as a save's first step stands).
    Checking,
    /// Saved: refused by the service, or saved with each computer's outcome (as the stand-in says).
    Saved,
    Saving,
}

pub(super) struct AllRun {
    pub(super) attempt: String,
    /// The button's words as it started (the count goes down as computers sign in).
    title: String,
    current: Option<Current>,
    /// The page opened last (its attempt), so a poll doesn't open it again.
    opened: Option<String>,
    /// The computer being asked can't be followed from here: it's skipped.
    skip: bool,
    /// The box's words for the step under way and the one after it.
    step: Option<String>,
    next: Option<String>,
}

impl AllRun {
    pub(super) fn title(&self) -> String {
        self.title.clone()
    }

    pub(super) fn step(&self) -> Option<String> {
        self.step.clone()
    }

    pub(super) fn next(&self) -> Option<String> {
        self.next.clone()
    }

    pub(super) fn skips(&self) -> bool {
        self.skip
    }
}

pub(super) struct TokenAsk {
    computer: String,
    action: String,
    form: MarketForm,
    field: Entity<TextField>,
}

/// What the open integration's sheet says, in the box's words.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetWords {
    pub name: String,
    pub line: String,
    pub signed_in: Option<String>,
    pub rows: Vec<RowWords>,
    /// Sign In on All as the box titles it.
    pub sign_in_all: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RowWords {
    pub computer: String,
    pub name: String,
    pub words: String,
    pub line: Option<String>,
    pub actions: Vec<String>,
    /// The sheet was opened for this computer's sign-in (its row in the Vault).
    pub focus: bool,
}

fn nonempty(words: &Option<String>) -> Option<String> {
    words.clone().filter(|words| !words.trim().is_empty())
}

impl MarketplaceView {
    /// Whether the box signs in on every computer from the sheet: what an added link is asked for.
    pub(super) fn signs_in_everywhere(&self) -> bool {
        self.keeps_sign_ins() && self.client.advertises(kuvo_box::marketplace::SIGN_IN_ALL)
    }

    /// Whether the box keeps each computer's sign-in and says it.
    pub(super) fn keeps_sign_ins(&self) -> bool {
        self.client.advertises(kuvo_box::marketplace::REMOTE_SIGN_IN)
    }

    /// The computer whose box answers this window, by its key (the one that receives a sign-in's
    /// callback and is asked to finish it).
    fn here_key(&self) -> Option<String> {
        self.computers().into_iter().find(|computer| computer.here).map(|computer| computer.key)
    }

    /// The open integration's sheet in words (the name once, each computer's row).
    pub fn sheet_words(&self) -> Option<SheetWords> {
        let item = self.sheet_item()?;
        if item.sign_ins.is_empty() {
            return None;
        }
        Some(SheetWords {
            name: item.title.clone(),
            line: nonempty(&item.host).or_else(|| nonempty(&item.address)).unwrap_or_else(|| item.summary.clone()),
            signed_in: item.signed_in.as_ref().map(|signed| signed.words.clone()),
            rows: item
                .sign_ins
                .iter()
                .map(|row| RowWords { computer: row.computer.clone(), name: row.name.clone(), words: row.words.clone(), line: row.line.clone(), actions: row.actions.iter().map(|action| action.title.clone()).collect(), focus: row.focus })
                .collect(),
            // (As its button says it: the computers ticked, where the box has the sheet pick them.)
            sign_in_all: match &item.pick {
                Some(pick) => pick.button(&self.picked_names()).filter(|_| item.sign_ins.len() > 1),
                None => item.checklist_action("sign-in-all").map(|action| action.title.clone()),
            },
        })
    }

    /// The ids of the actions the box offers on one computer's row of the open sheet.
    pub fn sheet_row_action_ids(&self, computer: &str) -> Vec<String> {
        self.row_of(computer).map(|row| row.actions.iter().map(|action| action.id.clone()).collect()).unwrap_or_default()
    }

    /// The open sheet's checkboxes: each computer, whether it's ticked and whether it can be changed.
    pub fn sheet_ticks(&self) -> Vec<(String, bool, bool)> {
        let Some(item) = self.sheet_item() else { return Vec::new() };
        item.sign_ins.iter().filter_map(|row| row.pick.map(|tick| (row.computer.clone(), self.ticked(row), tick.enabled))).collect()
    }

    /// The open sheet's primary button where it picks computers, the walk's step and the one after
    /// it, and how the last walk ended, in the box's words.
    pub fn sheet_walk_words(&self) -> (Option<String>, Option<String>, Option<String>, Option<String>) {
        let go = self.sheet_item().and_then(|item| item.pick.as_ref().and_then(|pick| pick.button(&self.picked_names())));
        let state = self.checklist_state();
        let run = state.and_then(|state| state.all.as_ref());
        (go, run.and_then(|run| run.step.clone()), run.and_then(|run| run.next.clone()), state.and_then(|state| state.done.as_ref().map(|(words, _)| words.clone())))
    }

    /// What's typed in the sheet's token field now (none: it has none).
    pub fn sheet_token_text(&self, cx: &App) -> Option<String> {
        self.checklist_state()?.token_field.as_ref().map(|field| field.read(cx).text().to_owned())
    }

    /// What the box said of the token's check, under its field (refused, or couldn't be checked).
    pub fn sheet_token_problem(&self) -> Option<String> {
        self.checklist_state()?.token_problem.clone()
    }

    /// Whether a row is ticked now: as the box ticked it, unless it was changed here.
    fn ticked(&self, row: &SignInRow) -> bool {
        let Some(tick) = row.pick else { return false };
        if !tick.enabled {
            return tick.ticked;
        }
        self.checklist_state().and_then(|state| state.ticks.get(&row.computer).copied()).unwrap_or(tick.ticked)
    }

    /// The computers ticked that a walk would go to (those that can be changed: the others are in
    /// already, or can't be signed in from here).
    fn picked(&self) -> Vec<SignInRow> {
        let Some(item) = self.sheet_item() else { return Vec::new() };
        item.sign_ins.iter().filter(|row| row.pick.is_some_and(|tick| tick.enabled) && self.ticked(row)).cloned().collect()
    }

    pub(super) fn picked_names(&self) -> Vec<&str> {
        let Some(item) = self.sheet_item() else { return Vec::new() };
        item.sign_ins.iter().filter(|row| row.pick.is_some_and(|tick| tick.enabled) && self.ticked(row)).map(|row| row.name.as_str()).collect()
    }

    fn tick(&mut self, computer: String, on: bool, cx: &mut Context<Self>) {
        if let Some(state) = self.checklist_mut() {
            state.ticks.insert(computer, on);
            state.done = None;
        }
        cx.notify();
    }

    /// The row's button, or its dots: the integration's sheet, with what's missing ticked (one
    /// computer: its sign-in starts).
    pub(super) fn open_missing(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_app(id, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.begin = Begin::Pick;
        }
    }

    /// Connect pressed where the integration is offered: its page, already connecting.
    pub(super) fn connect_app(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.open_app(id, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.begin = Begin::Connect;
        }
    }

    pub(super) fn checklist_state(&self) -> Option<&Checklist> {
        match &self.sheet {
            Some(Sheet::App(sheet)) => Some(&sheet.checklist),
            _ => None,
        }
    }

    fn checklist_mut(&mut self) -> Option<&mut Checklist> {
        match &mut self.sheet {
            Some(Sheet::App(sheet)) => Some(&mut sheet.checklist),
            _ => None,
        }
    }

    /// The open sheet's integration, as the box last said it.
    pub(super) fn sheet_item(&self) -> Option<&MarketItem> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        match &sheet.details {
            Reading::Ready(details) => Some(&details.item),
            _ => None,
        }
    }

    fn row_of(&self, computer: &str) -> Option<SignInRow> {
        self.sheet_item()?.sign_ins.iter().find(|row| row.computer == computer).cloned()
    }

    /// The sheet's details have arrived: what was waiting on them goes ahead.
    pub(super) fn details_read(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.read_stale(cx);
        let has_rows = self.sheet_item().is_some_and(|item| !item.sign_ins.is_empty());
        let Some(state) = self.checklist_mut() else { return };
        let begin = std::mem::take(&mut state.begin);
        if begin == Begin::Connect && !has_rows {
            return self.start_connecting(window, cx);
        }
        if !has_rows {
            return;
        }
        match begin {
            Begin::Nothing => {}
            #[cfg(feature = "stand-in")]
            Begin::All => {
                let title = match self.sheet_item().and_then(|item| item.pick.clone()) {
                    Some(pick) => pick.button(&self.picked_names()).unwrap_or_default(),
                    None => self.sheet_item().and_then(|item| item.checklist_action("sign-in-all")).map(|action| action.title.clone()).unwrap_or_default(),
                };
                self.sign_in_all(title, window, cx);
            }
            #[cfg(feature = "stand-in")]
            Begin::Token => {
                let here = self.here_key().unwrap_or_default();
                if let Some(row) = self.row_of(&here)
                    && let Some(action) = row.actions.iter().find(|action| action.form.is_some()).cloned()
                {
                    self.row_action(&row, &action, window, cx);
                }
            }
            #[cfg(feature = "stand-in")]
            Begin::Rename => self.start_rename(window, cx),
            #[cfg(feature = "stand-in")]
            Begin::Pasted(how) => {
                if let Some(field) = self.token_field(cx) {
                    field.update(cx, |field, cx| field.set_text("ghp_shot_fixture_token_only", cx));
                }
                match how {
                    Pasted::Ticked => {}
                    Pasted::Checking => {
                        if let Some(state) = self.checklist_mut() {
                            state.checking = true;
                        }
                    }
                    Pasted::Saving => {
                        // (As a save does: the token stays in its masked field until it's in everywhere.)
                        let picked: Vec<String> = self.picked().into_iter().map(|row| row.computer).collect();
                        let names = self.picked_names();
                        let words = self.sheet_item().and_then(|item| item.pick.as_ref()).and_then(|pick| pick.saving_on(&names));
                        if let Some(state) = self.checklist_mut() {
                            state.saving = Some(picked);
                            state.saving_words = words;
                        }
                    }
                    Pasted::Saved => self.save_token(window, cx),
                }
            }
            Begin::Pick | Begin::Connect => {
                // (A token for several computers: its one field, ready to paste in.)
                if self.sheet_item().is_some_and(|item| item.pick.as_ref().is_some_and(|pick| pick.field.is_some())) {
                    if let Some(field) = self.token_field(cx) {
                        window.focus(&field.read(cx).focus_handle(cx), cx);
                    }
                    return;
                }
                // (One computer: its sign-in, or its token form; several: the ticks are the box's.)
                let rows = self.sheet_item().map(|item| item.sign_ins.clone()).unwrap_or_default();
                let here = rows.iter().find(|row| row.here).cloned();
                if let Some(row) = here.filter(|row| matches!(row.state.as_str(), "not-signed-in" | "refused") && (rows.len() == 1 || row.actions.iter().any(|action| action.form.is_some())))
                    && let Some(action) = row.actions.iter().find(|action| action.id != "sign-out" && action.enabled).cloned()
                {
                    self.row_action(&row, &action, window, cx);
                }
            }
        }
    }

    /// Connects as its button does, unless it asks for a key first (its field has the keyboard then)
    /// or someone has connected it meanwhile.
    fn start_connecting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(AppSheet { details: Reading::Ready(details), fields, .. })) = &self.sheet else { return };
        if !fields.is_empty() || details.item.connection.as_deref() == Some("ready") {
            return;
        }
        let Some(action) = details.item.actions.iter().find(|action| matches!(action.id.as_str(), "add" | "connect") && action.enabled).map(|action| action.id.clone()) else { return };
        self.app_action(&action, window, cx);
    }

    #[cfg(feature = "stand-in")]
    /// A shot's state (`market-fleet-<step>`): an integration's sheet of computers, as it is as it's
    /// added, while it goes through the computers, afterwards, asking where to remove it.
    pub fn sample_fleet(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let step = slug.trim_start_matches("market-fleet-");
        let (app, just_added, begin, removing) = match step {
            "1-add" => return self.look_at(crate::stand_in::marketplace::looks::SERVICE.into(), window, cx),
            "2-computers" => ("cloudflare", true, Begin::Nothing, None),
            "3-signing" => ("cloudflare", true, Begin::All, None),
            "4-app" => ("linear", true, Begin::Nothing, None),
            "5-sheet" => ("cloudflare", false, Begin::Nothing, None),
            "6-remove" => ("cloudflare", false, Begin::Nothing, Some("here".to_owned())),
            "9-one" => ("linear", false, Begin::Nothing, None),
            "10-token" => ("github", false, Begin::Token, None),
            "11-rename" => ("cloudflare", false, Begin::Rename, None),
            _ => return,
        };
        self.open_app(app, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.just_added = just_added;
            state.begin = begin;
            state.removing = removing;
        }
    }

    #[cfg(feature = "stand-in")]
    /// A shot's state (`market-5571-<step>`, #5571): the list, filtered or not, or the sheet a row's
    /// button opens, picking computers or walking them.
    pub fn sample_5571(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let (app, begin) = match slug.trim_start_matches("market-5571-") {
            "sheet" => ("mcp-cloudflare-com", Begin::Pick),
            "walk" | "finished" | "finished-refused" => ("mcp-cloudflare-com", Begin::All),
            "token" | "token-away" => ("github", Begin::Pasted(Pasted::Ticked)),
            "token-checking" => ("github", Begin::Pasted(Pasted::Checking)),
            "token-saving" => ("github", Begin::Pasted(Pasted::Saving)),
            "token-refused" | "token-done" => ("github", Begin::Pasted(Pasted::Saved)),
            _ => return,
        };
        self.open_missing(app, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.begin = begin;
        }
    }

    /// The sheet's integration read again (the box's words for each computer), and the list under it.
    pub(super) fn reread_app(&mut self, cx: &mut Context<Self>) {
        self.read_now(cx);
        self.reread_details(cx);
    }

    /// The window's box's quiet line for each computer it knows is away, where one of the sheet's
    /// computers is (#994): what its row shows is what it last said.
    fn read_stale(&mut self, cx: &mut Context<Self>) {
        let away = self.sheet_item().is_some_and(|item| item.sign_ins.iter().any(|row| row.state == "away"));
        if !away {
            self.stale.clear();
            return;
        }
        let client = self.client.clone();
        let zone = crate::stale::zone();
        let read = cx.background_executor().spawn(async move { client.stale_lines(&zone) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                this.stale = read.unwrap_or_default().into_iter().map(|line| (line.computer.clone(), line)).collect();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Try Again on an away computer's line: the box reaches it again, and the sheet is read again.
    fn retry_computer(&mut self, computer: String, cx: &mut Context<Self>) {
        if self.stale_retrying.is_some() {
            return;
        }
        self.stale_retrying = Some(computer.clone());
        let client = self.client.clone();
        let reach = cx.background_executor().spawn(async move { client.connect_computer(&computer) });
        cx.spawn(async move |this, cx| {
            let _ = reach.await;
            this.update(cx, |this, cx| {
                this.stale_retrying = None;
                this.reread_details(cx);
                this.read_stale(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    /// Only the sheet's integration (what a poll needs: the list is read as the run ends).
    pub(super) fn reread_details(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let turned = self.turned;
        let (client, id, focus) = (self.client.clone(), sheet.id.clone(), sheet.focus.clone());
        let (wanted, on) = (id.clone(), focus.clone());
        let read = cx.background_executor().spawn(async move { client.marketplace_app_on(&wanted, on.as_deref()) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                if this.turned != turned && this.still_on(&id, focus.as_deref()) {
                    return this.reread_details(cx);
                }
                if this.still_on(&id, focus.as_deref())
                    && let Some(Sheet::App(sheet)) = &mut this.sheet
                {
                    if std::mem::take(&mut sheet.checklist.finishing) {
                        sheet.sign_in = None;
                        sheet.checklist.signing_on = None;
                    }
                    if let Ok(details) = read {
                        let again = details.read_again_in;
                        sheet.details = Reading::Ready(details);
                        this.read_app_again(again, cx);
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Turns the open integration off or on, on `computer` (none: the one that answers). Where
    /// there are several, that one's row says what's under way; else the page's top does.
    pub(super) fn turn(&mut self, computer: Option<String>, on: bool, window: &mut Window, cx: &mut Context<Self>) {
        let here = self.sheet_item().filter(|item| item.sign_ins.len() > 1).and_then(|item| item.sign_ins.iter().find(|row| row.here)).map(|row| row.computer.clone());
        let at = computer.clone().or(here);
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        if sheet.checklist.switching.is_some() {
            return;
        }
        sheet.checklist.switching = Some(Switching { at: at.clone(), on });
        sheet.checklist.switch_failed = None;
        sheet.checklist.just_added = false;
        let (id, focus) = (sheet.id.clone(), sheet.focus.clone());
        let asked = id.clone();
        let was = window.focused(cx);
        self.run(
            move |client| client.turn_marketplace_app(&id, on, computer.as_deref()),
            move |this, done, window, cx| {
                this.turned += 1;
                let still = this.still_on(&asked, focus.as_deref());
                if still && let Some(state) = this.checklist_mut() {
                    state.switching = None;
                }
                match done {
                    Ok(turned) => {
                        if still {
                            this.leave_fields(&was, window, cx);
                        }
                        this.take_turned(&asked, turned, cx);
                    }
                    Err(_) if !still => {}
                    Err(error) => {
                        let said = kuvo_box::accounts::said(&error);
                        match (at, this.checklist_mut()) {
                            (Some(at), Some(state)) => state.switch_failed = Some((at, said)),
                            _ => this.sheet_problem = Some(said),
                        }
                        // (It may have been done all the same: the page shows how it is.)
                        this.reread_details(cx);
                    }
                }
            },
            window,
            cx,
        );
    }

    /// An integration turned off or on: its row and, where it's open, its page, as they are now.
    pub(super) fn take_turned(&mut self, id: &str, turned: Turned, cx: &mut Context<Self>) {
        match (turned.row, &mut self.market) {
            (Some(row), Reading::Ready(market)) if market.page.is_some() => market.page.as_mut().expect("checked above").put(row),
            _ => self.read_now(cx),
        }
        let Some(Sheet::App(sheet)) = self.sheet.as_mut().filter(|sheet| matches!(sheet, Sheet::App(sheet) if sheet.id == id)) else { return };
        let Some(mut details) = turned.app else { return self.reread_details(cx) };
        // (Opened for one computer's sign-in: that row stays marked.)
        if let Some(on) = &sheet.focus {
            details.item.pick = None;
            for row in &mut details.item.sign_ins {
                row.focus = row.computer == *on;
                row.pick = None;
            }
        }
        let again = details.read_again_in;
        sheet.details = Reading::Ready(details);
        self.read_app_again(again, cx);
    }

    /// What a row's action does: a token form opens under it; the others go to the box.
    pub(super) fn row_action(&mut self, row: &SignInRow, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(action.id.as_str(), "turn-off" | "turn-on") {
            return self.turn(Some(row.computer.clone()), action.id == "turn-on", window, cx);
        }
        if let Some(form) = action.form.clone() {
            let field = form.fields.first().map(|field| {
                let mut field = field.clone();
                field.placeholder = field.placeholder.or_else(|| Some(field.title.clone()));
                self.field(&field, cx)
            });
            if let (Some(field), Some(state)) = (field, self.checklist_mut()) {
                state.token = Some(TokenAsk { computer: row.computer.clone(), action: action.id.clone(), form, field: field.clone() });
                window.focus(&field.read(cx).focus_handle(cx), cx);
                cx.notify();
            }
            return;
        }
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let (id, focus, computer, action_id) = (sheet.id.clone(), sheet.focus.clone(), row.computer.clone(), action.id.clone());
        let on = computer.clone();
        let asked = id.clone();
        self.run(
            move |client| client.app_sign_in_on(&id, &action_id, &computer, None),
            move |this, done, window, cx| match done {
                Ok(Connected::SignIn(sign_in)) if !this.still_on(&asked, focus.as_deref()) => {
                    // (The sheet was closed or another opened meanwhile: its page isn't opened.)
                    let (client, attempt) = (this.client.clone(), sign_in.attempt);
                    cx.background_executor().spawn(async move { client.cancel_marketplace_sign_in(&asked, &attempt) }).detach();
                }
                Ok(Connected::SignIn(sign_in)) => {
                    this.clear_callback(cx);
                    kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
                    if let Some(state) = this.checklist_mut() {
                        state.signing_on = Some(on);
                    }
                    this.follow_sign_in(sign_in, window, cx);
                    this.reread_app(cx);
                }
                Ok(Connected::Done { .. }) => this.reread_app(cx),
                Err(_) if !this.still_on(&asked, focus.as_deref()) => {}
                Err(error) => {
                    this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                    this.reread_app(cx);
                }
            },
            window,
            cx,
        );
    }

    /// Whether the open sheet is still the one of integration `id`, opened for the same computer's
    /// sign-in (`focus`, its key; none: for no one computer).
    pub(super) fn still_on(&self, id: &str, focus: Option<&str>) -> bool {
        matches!(&self.sheet, Some(Sheet::App(sheet)) if sheet.id == id && sheet.focus.as_deref() == focus)
    }

    /// A pasted address belongs to the sign-in it was pasted for.
    fn clear_callback(&mut self, cx: &mut Context<Self>) {
        if let Some(Sheet::App(sheet)) = &self.sheet {
            let callback = sheet.callback.clone();
            callback.update(cx, |field, cx| field.set_text("", cx));
        }
    }

    /// The token typed on a row is sent to its computer.
    fn submit_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Some(ask) = &sheet.checklist.token else { return };
        let token = ask.field.read(cx).text().trim().to_owned();
        if token.is_empty() {
            return;
        }
        let (id, computer, action) = (sheet.id.clone(), ask.computer.clone(), ask.action.clone());
        self.run(
            move |client| client.app_sign_in_on(&id, &action, &computer, Some(&token)),
            |this, done, _, cx| match done {
                Ok(_) => {
                    if let Some(state) = this.checklist_mut() {
                        state.token = None;
                    }
                    this.reread_app(cx);
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    /// Cancels the sign-in whose page is open for one computer.
    fn cancel_row(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        let (client, id) = (self.client.clone(), sheet.id.clone());
        let attempt = sheet.sign_in.take().map(|sign_in| sign_in.attempt);
        sheet.checklist.signing_on = None;
        self.following = None;
        if let Some(attempt) = attempt {
            cx.background_executor().spawn(async move { client.cancel_marketplace_sign_in(&id, &attempt) }).detach();
        }
        self.reread_app(cx);
        cx.notify();
    }

    // ---- Sign In on All ----

    /// Goes through the computers in turn, each one's page opened here as its turn comes.
    pub(super) fn sign_in_all(&mut self, title: String, window: &mut Window, cx: &mut Context<Self>) {
        let picks = self.sheet_item().is_some_and(|item| item.pick.is_some()).then(|| self.picked().into_iter().map(|row| row.computer).collect::<Vec<String>>());
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        if sheet.checklist.all.is_some() {
            return;
        }
        sheet.checklist.done = None;
        let (id, focus) = (sheet.id.clone(), sheet.focus.clone());
        let asked = id.clone();
        self.run(
            move |client| match &picks {
                Some(picks) => client.sign_in_all(&id, SignInStep::StartOn(picks)),
                None => client.sign_in_all(&id, SignInStep::Start),
            },
            move |this, started, window, cx| match started {
                Ok(all) if !this.still_on(&asked, focus.as_deref()) => {
                    // (The sheet was closed or another opened meanwhile: the run is stopped.)
                    let (client, attempt) = (this.client.clone(), all.attempt);
                    cx.background_executor().spawn(async move { client.sign_in_all(&asked, SignInStep::Cancel { attempt: &attempt }) }).detach();
                }
                Ok(all) => {
                    if this.take_all(all, Some(title), window, cx) {
                        this.follow_all(window, cx);
                    }
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    /// What the box said of the run: opens the page of the computer whose turn it is, once; false
    /// when it's over.
    fn take_all(&mut self, all: SignInAll, title: Option<String>, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let here = self.here_key();
        let running = all.running();
        let all_in = all.done_tone.as_deref() == Some("good");
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return false };
        if !running {
            let state = &mut sheet.checklist;
            state.done = all.done.clone().map(|words| (words, all_in));
            state.ticks.clear();
            state.all = None;
            state.signing_on = None;
            state.token = None;
            sheet.sign_in = None;
            self.clear_callback(cx);
            self.reread_app(cx);
            return false;
        }
        let was = sheet.checklist.all.take();
        let title = title.or_else(|| was.as_ref().map(|run| run.title.clone())).unwrap_or_default();
        let mut opened = was.and_then(|run| run.opened);
        let mut skip = false;
        let mut open = None;
        match &all.current {
            Some(Current { computer, callback_computer, sign_in: Some(sign_in) }) => {
                // (A computer from before sign-ins were kept per computer takes the address its own
                // browser ends on: not one this window can follow, so it's skipped.)
                if callback_computer.as_ref().is_some_and(|key| here.as_ref().is_some_and(|here| here != key)) {
                    skip = true;
                } else if opened.as_deref() != Some(sign_in.attempt.as_str()) {
                    opened = Some(sign_in.attempt.clone());
                    open = Some((computer.clone(), sign_in.clone()));
                }
            }
            Some(Current { computer, sign_in: None, .. }) => {
                // (A token is typed on its own computer; another's is skipped.)
                if here.as_ref().is_some_and(|here| here != computer) {
                    skip = true;
                }
            }
            None => {}
        }
        let opened_now = open.is_some();
        if let Some((computer, sign_in)) = open {
            kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
            sheet.checklist.signing_on = Some(computer);
            sheet.sign_in = Some(sign_in);
        } else if skip || !matches!(&all.current, Some(Current { sign_in: Some(_), .. })) {
            // (No page for the computer whose turn it is: the last one's page and token form go.)
            sheet.checklist.signing_on = None;
            sheet.sign_in = None;
        }
        let token_on = match &all.current {
            Some(Current { computer, sign_in: None, .. }) if !skip => Some(computer.clone()),
            _ => None,
        };
        if token_on.is_none() || sheet.checklist.token.as_ref().is_some_and(|ask| Some(&ask.computer) != token_on.as_ref()) {
            sheet.checklist.token = None;
        }
        let clear = opened_now || sheet.sign_in.is_none();
        sheet.checklist.all = Some(AllRun { attempt: all.attempt, title, current: all.current, opened, skip, step: all.step, next: all.next });
        if let Some(computer) = token_on
            && sheet.checklist.token.is_none()
            && let Some(row) = self.row_of(&computer)
            && let Some(action) = row.actions.iter().find(|action| action.form.is_some() && action.enabled).cloned()
            && let Some(form) = action.form.clone()
            && let Some(first) = form.fields.first()
        {
            let field = self.field(first, cx);
            if let Some(state) = self.checklist_mut() {
                state.token = Some(TokenAsk { computer, action: action.id.clone(), form, field });
            }
        }
        if clear {
            self.clear_callback(cx);
        }
        self.reread_details(cx);
        true
    }

    /// Follows the run until the box says it's over (or the sheet closes): asks what's next, and
    /// reads the integration again so each row says how it stands.
    fn follow_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.following = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                let step = this
                    .update(cx, |this, _| match this.checklist_state().and_then(|state| state.all.as_ref()) {
                        Some(run) => Some((run.skip, run.attempt.clone(), run.current.as_ref().map(|current| current.computer.clone()))),
                        None => None,
                    })
                    .ok()
                    .flatten();
                let Some((skip, attempt, computer)) = step else { break };
                if !skip {
                    cx.background_executor().timer(Duration::from_millis(1500)).await;
                }
                let id = this.update(cx, |this, _| match &this.sheet {
                    Some(Sheet::App(sheet)) => Some(sheet.id.clone()),
                    _ => None,
                });
                let Some(id) = id.ok().flatten() else { break };
                let client = client.clone();
                let answered = cx
                    .background_executor()
                    .spawn(async move {
                        let step = match (skip, computer.as_deref()) {
                            (true, Some(computer)) => SignInStep::Skip { attempt: &attempt, computer },
                            (_, computer) => SignInStep::Next { attempt: &attempt, computer },
                        };
                        client.sign_in_all(&id, step)
                    })
                    .await;
                let keep = this
                    .update_in(cx, |this, window, cx| {
                        let keep = match answered {
                            Ok(all) => this.take_all(all, None, window, cx),
                            Err(error) => {
                                this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                                if let Some(state) = this.checklist_mut() {
                                    state.all = None;
                                    state.signing_on = None;
                                }
                                this.reread_app(cx);
                                false
                            }
                        };
                        cx.notify();
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    /// Leaves the current computer for later and goes on to the next.
    fn skip_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Some(run) = &sheet.checklist.all else { return };
        let Some(current) = &run.current else { return };
        let (id, attempt, computer) = (sheet.id.clone(), run.attempt.clone(), current.computer.clone());
        self.run(
            move |client| client.sign_in_all(&id, SignInStep::Skip { attempt: &attempt, computer: &computer }),
            |this, answered, window, cx| match answered {
                Ok(all) => {
                    this.take_all(all, None, window, cx);
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    /// Stops going through the computers: those already signed in stay so.
    pub(super) fn stop_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Some(run) = &sheet.checklist.all else { return };
        let (id, attempt) = (sheet.id.clone(), run.attempt.clone());
        self.following = None;
        self.run(
            move |client| client.sign_in_all(&id, SignInStep::Cancel { attempt: &attempt }),
            |this, done, _, cx| {
                if let Err(error) = done {
                    this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                }
                if let Some(Sheet::App(sheet)) = &mut this.sheet {
                    sheet.checklist.all = None;
                    sheet.checklist.signing_on = None;
                    sheet.checklist.token = None;
                    sheet.sign_in = None;
                }
                this.clear_callback(cx);
                this.reread_app(cx);
            },
            window,
            cx,
        );
    }

    /// A sign-in finished from the address pasted here: where it goes on from.
    pub(super) fn finished_here(&mut self, cx: &mut Context<Self>) {
        self.clear_callback(cx);
        if self.checklist_state().is_some_and(|state| state.all.is_some()) {
            // (The run asks the box what's next.)
            self.reread_app(cx);
            return;
        }
        self.connected(cx);
    }

    // ---- Rename and remove ----

    pub(super) fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.sheet_item() else { return };
        let name = item.title.clone();
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).in_frame().submits_on_enter(true);
            field.set_text(name, cx);
            field
        });
        cx.subscribe_in(&field, window, |this, field, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Submit(_) => this.save_rename(window, cx),
            TextFieldEvent::Cancel => this.stop_rename(cx),
            TextFieldEvent::Changed => {
                let _ = field;
            }
        })
        .detach();
        window.focus(&field.read(cx).focus_handle(cx), cx);
        if let Some(state) = self.checklist_mut() {
            state.rename = Some(field);
        }
        cx.notify();
    }

    pub(super) fn stop_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.checklist_mut() {
            state.rename = None;
        }
        cx.notify();
    }

    /// A name is being changed on the page.
    pub(super) fn renaming(&self) -> bool {
        self.checklist_state().is_some_and(|state| state.rename.is_some())
    }

    pub(super) fn save_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let Some(field) = &sheet.checklist.rename else { return };
        let name = field.read(cx).text().trim().to_owned();
        let id = sheet.id.clone();
        if name.is_empty() {
            return;
        }
        self.run(
            move |client| client.rename_marketplace_app(&id, &name),
            |this, done, _, cx| match done {
                Ok(_) => {
                    this.stop_rename(cx);
                    this.reread_app(cx);
                }
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    /// Remove… asks where it goes (the scopes the box offers) before anything is removed.
    pub(super) fn ask_remove(&mut self, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
        let scope = action.default_scope.clone().or_else(|| action.scopes.first().map(|scope| scope.id.clone())).unwrap_or_else(|| "all".into());
        if let Some(state) = self.checklist_mut() {
            state.removing = Some(scope);
        }
        window.focus(&self.confirm_focus, cx);
        cx.notify();
    }

    fn remove_scoped(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        let Some(scope) = sheet.checklist.removing.take() else { return };
        let (id, title) = (sheet.id.clone(), sheet.details.ready().map(|details| details.item.title.clone()).unwrap_or_default());
        let everywhere = scope == "all";
        self.run(
            move |client| client.remove_marketplace_app_from(&id, &scope),
            move |this, done, _, cx| match done {
                Ok(_) if everywhere => this.removed(&title, None, cx),
                Ok(_) => this.reread_app(cx),
                Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
            },
            window,
            cx,
        );
    }

    /// Where to remove it from: the box's two scopes, asked once, over the sheet.
    pub(super) fn remove_card(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let scope = sheet.checklist.removing.clone()?;
        let item = self.sheet_item()?.clone();
        let action = item.checklist_action("remove")?.clone();
        let words = item.actions.iter().find(|each| each.id == "remove").and_then(|each| each.confirm.clone());
        let title = words.as_ref().map(|confirm| confirm.title.clone()).unwrap_or_else(|| action.title.clone());
        let button = words.map(|confirm| confirm.button).filter(|button| !button.is_empty()).unwrap_or_else(|| "Remove".into());
        let count = action.scopes.len();
        let radios = action.scopes.iter().enumerate().map(|(ix, choice)| {
            let picked = choice.id.clone();
            kuvo_ui::OptionCard::row(format!("market-remove-scope-{}", choice.id), choice.title.clone(), ix + 1 == count)
                .first(ix == 0)
                .selected(choice.id == scope)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(state) = this.checklist_mut() {
                        state.removing = Some(picked.clone());
                    }
                    cx.notify();
                }))
        });
        let choice = kuvo_ui::option_list(cx).children(radios).into_any_element();
        let card = kuvo_ui::ConfirmDialog::new("market-confirm", title, button)
            .choice(choice)
            .button_ids("market-confirm-cancel", "market-confirm-go")
            .track_focus(&self.confirm_focus)
            .on_cancel(crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                if let Some(state) = this.checklist_mut() {
                    state.removing = None;
                }
                cx.notify();
            }))
            .on_confirm(crate::overlay::closing(cx, |this: &mut Self, window, cx| this.remove_scoped(window, cx)))
            .into_any_element();
        let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
            if let Some(state) = this.checklist_mut() {
                state.removing = None;
            }
            cx.notify();
        });
        Some(crate::settings::page::sheet(card, dismiss, cx))
    }

    // ---- A token pasted once (#5571) ----

    /// The token integration's one field, made as the sheet first draws it.
    pub(super) fn token_field(&mut self, cx: &mut Context<Self>) -> Option<Entity<TextField>> {
        let field = self.sheet_item()?.pick.as_ref()?.field.clone()?;
        if let Some(made) = self.checklist_state().and_then(|state| state.token_field.clone()) {
            return Some(made);
        }
        let mut field = field;
        field.placeholder = field.placeholder.or_else(|| Some(field.title.clone()));
        let made = self.field(&field, cx);
        // (Save and Try Again follow what's in it.)
        cx.observe(&made, |_, _, cx| cx.notify()).detach();
        if let Some(state) = self.checklist_mut() {
            state.token_field = Some(made.clone());
        }
        Some(made)
    }

    /// Checks what's pasted with the service (the box does), and only then saves it on each
    /// computer ticked; each computer's outcome is said on its row. A token the service refuses,
    /// or that can't be checked, is saved nowhere: the box's words say so under the field. The
    /// token stays in the masked field (and nowhere else) until every computer ticked has saved
    /// it, so it can be fixed, or sent again with Try Again; it's emptied then, or as the sheet
    /// closes.
    pub(super) fn save_token(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let picked: Vec<String> = self.picked().into_iter().map(|row| row.computer).collect();
        let Some(field) = self.checklist_state().and_then(|state| state.token_field.clone()) else { return };
        // (What's pasted goes as it is: the box says if it isn't a token.)
        let token = field.read(cx).text().to_string();
        if picked.is_empty() || token.is_empty() {
            return;
        }
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        let id = sheet.id.clone();
        sheet.checklist.checking = true;
        sheet.checklist.token_problem = None;
        self.sheet_problem = None;
        self.run(
            {
                let (id, token, picked) = (id.clone(), token.clone(), picked.clone());
                move |client| client.check_token(&id, &token, &picked)
            },
            move |this, done, window, cx| {
                let Some(state) = this.checklist_mut() else { return };
                state.checking = false;
                match done {
                    Ok(()) => this.save_checked_token(id, token, picked, window, cx),
                    Err(error) => state.token_problem = Some(kuvo_box::accounts::said(&error)),
                }
            },
            window,
            cx,
        );
    }

    /// The token the service took, saved on each computer ticked.
    fn save_checked_token(&mut self, id: String, token: String, picked: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let names = self.picked_names();
        let words = self.sheet_item().and_then(|item| item.pick.as_ref()).and_then(|pick| pick.saving_on(&names));
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return };
        sheet.checklist.saving = Some(picked.clone());
        sheet.checklist.saving_words = words;
        for computer in &picked {
            sheet.checklist.saved.remove(computer);
        }
        self.sheet_problem = None;
        self.run(
            move |client| client.save_token(&id, &token, &picked),
            |this, done, _, cx| {
                if let Some(state) = this.checklist_mut() {
                    state.saving = None;
                    state.saving_words = None;
                    state.ticks.clear();
                }
                match done {
                    Ok(saved) => {
                        let all_in = saved.computers.iter().all(|row| row.state == "signed-in");
                        if let Some(state) = this.checklist_mut() {
                            state.saved.extend(saved.computers.into_iter().map(|row| (row.computer.clone(), row)));
                            // (Every computer ticked has it: it's no longer kept, even in the field.)
                            if all_in && let Some(field) = state.token_field.clone() {
                                field.update(cx, |field, cx| field.set_text("", cx));
                            }
                        }
                    }
                    Err(error) => this.sheet_problem = Some(kuvo_box::accounts::said(&error)),
                }
                this.reread_app(cx);
            },
            window,
            cx,
        );
    }

    /// Try Again on a computer whose token wasn't saved: only the ones that weren't are ticked,
    /// and the token still in the field is sent to them again.
    fn try_token_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.sheet_item().map(|item| item.sign_ins.clone()).unwrap_or_default();
        let Some(state) = self.checklist_mut() else { return };
        let failed: Vec<String> = state.saved.values().filter(|row| row.state == "failed").map(|row| row.computer.clone()).collect();
        for row in rows.iter().filter(|row| row.pick.is_some_and(|tick| tick.enabled)) {
            state.ticks.insert(row.computer.clone(), failed.contains(&row.computer));
        }
        self.save_token(window, cx);
    }

    /// Whether the token field has nothing in it (or there's none).
    pub(super) fn token_empty(&self, cx: &App) -> bool {
        self.checklist_state().and_then(|state| state.token_field.as_ref()).is_none_or(|field| field.read(cx).text().is_empty())
    }

    /// The page of the computer whose turn it is, opened again (it was closed in the browser).
    pub(super) fn open_again(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        if let Some(sign_in) = &sheet.sign_in {
            kuvo_ui::links::open(&sign_in.opens, kuvo_ui::links::Place::SignIn, cx);
        }
    }

    // ---- A computer's row ----

    /// What else there is to do for one computer.
    pub(super) fn row_menu(&self, row: &SignInRow, cx: &mut Context<Self>) -> impl Fn(&mut Window, &mut App) -> Entity<Menu> + use<> {
        let (view, row) = (cx.entity().downgrade(), row.clone());
        move |_, cx| {
            let (view, row) = (view.clone(), row.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(200.));
                for action in row.actions.iter().cloned() {
                    let (view, row) = (view.clone(), row.clone());
                    let mut entry = MenuEntry::new(action.title.clone()).disabled(!action.enabled);
                    if action.destructive() || action.id == "sign-out" {
                        entry = entry.destructive();
                    }
                    if let Some(why) = action.why.clone() {
                        entry = entry.description(why);
                    }
                    menu = menu.entry(entry.on_select(move |window, cx| {
                        view.update(cx, |this, cx| this.row_action(&row, &action, window, cx)).ok();
                    }));
                }
                menu
            })
        }
    }

    /// One computer's row: its name, the box's words for where its sign-in stands, and what the box
    /// lets you do there.
    pub(super) fn computer_row(&mut self, row: &SignInRow, last: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let ticked = self.ticked(row);
        let token_empty = self.token_empty(cx);
        let picking = self.sheet_item().is_some_and(|item| item.pick.is_some());
        let saving_words = self.sheet_item().and_then(|item| item.pick.as_ref()).and_then(|pick| pick.saving.clone()).unwrap_or_default();
        let Some(Sheet::App(sheet)) = &self.sheet else { return Vec::new() };
        let state = &sheet.checklist;
        let running = state.all.is_some();
        // (A token being saved on this computer now, and what it said of the last save.)
        let saving = state.saving.as_ref().is_some_and(|saving| saving.contains(&row.computer));
        let saved = state.saved.get(&row.computer).cloned();
        let switching = state.switching.clone();
        let turning = switching.clone().filter(|switching| switching.at.as_deref() == Some(row.computer.as_str()));
        // (Away since: its row says that itself.)
        let unturned = state.switch_failed.clone().filter(|(at, _)| *at == row.computer && turning.is_none() && row.state != "away").map(|(_, words)| words);
        let failed = saved.clone().filter(|saved| saved.state == "failed");
        // (A walk or a save under way or just over: each computer signed in says so with a tick, in place.)
        let walked = running || state.done.is_some() || saved.is_some();
        let tick = row.pick.filter(|_| picking && !running && state.saving.is_none());
        let turn = state.all.as_ref().and_then(|run| run.current.as_ref()).is_some_and(|current| current.computer == row.computer);
        let single = state.signing_on.as_deref() == Some(row.computer.as_str()) && !running;
        // (A page is open for one computer: another sign-in waits, or it would be left behind.)
        let page_open = sheet.sign_in.is_some() && !running;
        let paste = (!self.client.here()).then(|| sheet.callback.clone());
        let page = sheet.sign_in.clone().filter(|_| state.signing_on.as_deref() == Some(row.computer.as_str()));
        let token = state.token.as_ref().filter(|ask| ask.computer == row.computer).map(|ask| (ask.form.clone(), ask.field.clone()));
        let (dot, words_color) = match row.state.as_str() {
            "signed-in" => (c.success, c.text_muted),
            "signing-in" => (c.accent, c.text),
            "refused" => (c.danger, c.danger),
            "cant-keep" | "waiting-for-integration" | "waiting-for-key" | "vault-locked" => (c.warning, c.text_muted),
            "away" => (c.border_strong, c.text_faint),
            _ => (c.text_faint, c.text_muted),
        };
        // (A computer that can't be picked now and isn't in: its name greyed with its checkbox.)
        let greyed = tick.is_some_and(|tick| !tick.enabled && !tick.ticked);
        let key = row.computer.clone();
        let words = if let Some(turning) = &turning {
            let key = key.clone();
            div()
                .debug_selector(move || format!("market-turning-{key}"))
                .flex()
                .items_center()
                .gap(space::S1_5)
                .child(kuvo_ui::small::spinner(SharedString::from(format!("market-turning-spinner-{}", row.computer)), IconSize::Indicator, c.accent))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text).child(turning.words()))
                .into_any_element()
        } else if saving {
            div()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .child(kuvo_ui::small::spinner(SharedString::from(format!("market-saving-spinner-{key}")), IconSize::Indicator, c.accent))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text).child(saving_words))
                .into_any_element()
        } else if let Some(failed) = failed.as_ref().filter(|_| row.state != "signed-in") {
            div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("market-saved-failed-{key}")
                })
                .flex()
                .items_center()
                .gap(space::S1_5)
                .child(kuvo_ui::StatusDot::new(c.danger).size(kuvo_ui::DotSize::Small))
                .child(div().text_ui(TypeSize::Caption).text_color(c.danger).child(failed.words.clone()))
                .into_any_element()
        } else if row.state == "signing-in" {
            div()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .child(kuvo_ui::small::spinner(SharedString::from(format!("market-signin-spinner-{key}")), IconSize::Indicator, c.accent))
                .child(div().text_ui(TypeSize::Caption).text_color(words_color).child(row.words.clone()))
                .into_any_element()
        } else if walked && row.state == "signed-in" {
            div()
                .debug_selector({
                    let key = key.clone();
                    move || format!("market-signin-done-{key}")
                })
                .flex()
                .items_center()
                .gap(space::S1)
                .child(Icon::new(IconName::Check).size(IconSize::XSmall).color(c.success))
                .child(div().text_ui(TypeSize::Caption).text_color(c.text).child(row.words.clone()))
                .into_any_element()
        } else {
            div().flex().items_center().gap(space::S1_5).child(kuvo_ui::StatusDot::new(dot).size(kuvo_ui::DotSize::Small)).child(div().text_ui(TypeSize::Caption).text_color(words_color).child(row.words.clone())).into_any_element()
        };
        let busy = self.working || running || page_open;
        let unsaved = failed.as_ref().filter(|_| row.state != "signed-in" && !saving);
        let retry = unsaved.and_then(|failed| failed.actions.first().cloned()).filter(|_| !token_empty);
        let paste_again = unsaved.filter(|_| token_empty).and_then(|failed| failed.paste_again.clone());
        let trailing: Option<AnyElement> = if let Some(action) = retry {
            // (That computer's token wasn't saved: Try Again sends it the token still in the field.)
            Some(Button::new(SharedString::from(format!("market-saved-retry-{key}")), action.title).size(ButtonSize::Small).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.try_token_again(window, cx))).into_any_element())
        } else if let Some(words) = paste_again {
            // (The token is no longer in the field: nothing to send until it's pasted again.)
            Some(div().debug_selector(|| "market-saved-paste-again".into()).flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(words).into_any_element())
        } else if turn {
            Some(Button::new(SharedString::from(format!("market-signin-skip-{key}")), "Skip").ghost().size(ButtonSize::Small).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.skip_current(window, cx))).into_any_element())
        } else if single {
            Some(Button::new(SharedString::from(format!("market-signin-cancel-{key}")), "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.cancel_row(cx))).into_any_element())
        } else if row.focus && token.is_none() && !row.actions.is_empty() && !running && !page_open {
            // (Opened for this computer's sign-in, from its row in the Vault: what can be done
            // there, each its own button, Sign Out quiet beside the others.)
            let buttons: Vec<AnyElement> = row
                .actions
                .iter()
                .filter(|action| action.id != "turn-off")
                .map(|action| {
                    let (row, action) = (row.clone(), action.clone());
                    let mut button = Button::new(SharedString::from(format!("market-signin-{}-{}", row.computer, action.id)), action.title.clone()).size(ButtonSize::Small).disabled(!action.enabled || busy);
                    if action.id == "sign-out" {
                        button = button.ghost();
                    }
                    button.on_click(cx.listener(move |this, _, window, cx| this.row_action(&row, &action, window, cx))).into_any_element()
                })
                .collect();
            Some(div().flex_none().flex().items_center().gap(space::S2).children(buttons).into_any_element())
        } else if row.removed_here || (picking && row.pick.is_some_and(|tick| tick.enabled)) {
            // (Ticked to go, it has no button of its own: the sheet's one signs in on all ticked.)
            None
        } else if row.state == "signed-in" {
            let actions = row.actions.clone();
            if actions.is_empty() || running || page_open {
                None
            } else {
                let trigger = Button::icon_only(SharedString::from(format!("market-signin-more-{key}")), IconName::More, "More").ghost().size(ButtonSize::Small).disabled(switching.is_some()).into_any_element();
                let build = self.row_menu(row, cx);
                Some(PopoverMenu::new(SharedString::from(format!("market-signin-menu-{key}")), trigger, build).with_handle(self.menus.entry(key.clone()).or_default().clone()).into_any_element())
            }
        } else if token.is_some() {
            // (Its field below has the button.)
            None
        } else {
            // (The one thing to do there: Sign In, Try Again; the box says it, or none.)
            row.actions.iter().find(|action| action.id != "sign-out").map(|action| {
                let (row, action) = (row.clone(), action.clone());
                Button::new(SharedString::from(format!("market-signin-{}", row.computer)), action.title.clone())
                    .size(ButtonSize::Small)
                    .disabled(!action.enabled || busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.row_action(&row, &action, window, cx)))
                    .into_any_element()
            })
        };
        let stale = self.stale.get(&key).filter(|_| row.state == "away").cloned().map(|line| {
            let retrying = self.stale_retrying.as_deref() == Some(key.as_str());
            let computer = key.clone();
            let retry: Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App)> = Box::new(cx.listener(move |this, _, _, cx| this.retry_computer(computer.clone(), cx)));
            // (Nothing on the row is changed meanwhile: the short words.)
            let line = crate::stale::Line { words: line.short_words().to_owned(), ..line };
            crate::stale::note(&format!("market-stale-{key}"), &line, retrying, Some(retry), cx)
        });
        let selector = format!("market-signins-row-{key}");
        let start: AnyElement = match tick {
            // (Picking computers: a checkbox in the computer's place; greyed where it can't change.)
            Some(tick) => {
                let (view, computer) = (cx.entity().downgrade(), row.computer.clone());
                div()
                    .size(px(28.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(Checkbox::new(SharedString::from(format!("market-pick-{key}")), ticked).disabled(!tick.enabled || busy).on_change(move |on, _, cx| {
                        let computer = computer.clone();
                        view.update(cx, |this, cx| this.tick(computer, on, cx)).ok();
                    }))
                    .into_any_element()
            }
            None => div().size(px(28.)).flex_none().rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).flex().items_center().justify_center().child(Icon::new(IconName::Computer).size(IconSize::XSmall).color(c.icon)).into_any_element(),
        };
        // (Not answering: the box's line on its own row, in place of its away words, so the others
        // don't look stale.)
        let line = match stale {
            Some(stale) => stale.into_any_element(),
            None => div()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(words)
                .children(unturned.map(|why| {
                    let key = row.computer.clone();
                    div().debug_selector(move || format!("market-turn-failed-{key}")).text_ui(TypeSize::Caption).text_color(c.danger).child(why)
                }))
                .children(failed.as_ref().filter(|_| row.state != "signed-in").and_then(|failed| nonempty(&failed.line)).or_else(|| nonempty(&row.line)).map(|line| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(line)))
                .into_any_element(),
        };
        let mut out = vec![
            ListRow::new(SharedString::from(selector.clone()), row.name.clone())
                .selector(selector)
                .inset()
                .spacing(RowSpacing::Dense)
                // (The computer it was opened for, from its row in the Vault: marked, as a picked
                // row is.)
                .selected(row.focus)
                .muted(greyed)
                .start_slot(start)
                .description_element(line)
                .when_some(trailing, |row, trailing| row.end_slot(trailing))
                .into_any_element(),
        ];
        if let Some(sign_in) = page {
            let opens = sign_in.opens.clone();
            out.push(
                div()
                    .debug_selector(|| "market-signin-page".into())
                    .ml(px(40.))
                    .mb(space::S2)
                    .px(space::S3)
                    .py(space::S2)
                    .rounded(radius::NAV)
                    .bg(c.sunken)
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(Icon::new(IconName::Globe).size(IconSize::XSmall).color(c.text_muted))
                            .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(sign_in.title.clone()))
                            .child(Button::new("market-signin-copy-link", "Copy Link").ghost().size(ButtonSize::Small).icon(IconName::Copy).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(opens.clone())))),
                    )
                    // (A sign-in for another computer finishes with the address the browser here ends on.)
                    .children(paste.map(|callback| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(self.label(sign_in.callback_label.clone(), cx))
                            .child(self.input("market-field-callback".into(), &callback, true, cx))
                            .child(div().flex().justify_end().child(Button::new("market-finish-sign-in", sign_in.submit.clone()).primary().size(ButtonSize::Small).loading(self.working).on_click(cx.listener(|this, _, window, cx| this.finish_sign_in(window, cx)))))
                    }))
                    .into_any_element(),
            );
        }
        if let Some((form, field)) = token {
            out.push(
                div()
                    .debug_selector(|| "market-signin-token".into())
                    .ml(px(40.))
                    .mb(space::S2)
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().child(self.input("market-signin-token-field".into(), &field, true, cx)))
                    .child(Button::new("market-signin-token-cancel", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        if let Some(state) = this.checklist_mut() {
                            state.token = None;
                        }
                        cx.notify();
                    })))
                    .child(Button::new("market-signin-token-go", form.submit.clone()).primary().size(ButtonSize::Small).loading(self.working).on_click(cx.listener(|this, _, window, cx| this.submit_token(window, cx))))
                    .into_any_element(),
            );
        }
        if !last {
            out.push(Divider::horizontal().into_any_element());
        }
        out
    }

}

/// The sheet's computers, scrolled once so the row it was opened for (`focused`: its place among
/// them) is in view, as they're first drawn.
pub(super) fn reveal_row(list: gpui::Div, focused: Option<(usize, std::rc::Rc<std::cell::Cell<bool>>)>, scroll: gpui::ScrollHandle) -> gpui::Div {
    let Some((ix, reveal)) = focused else { return list };
    list.on_children_prepainted(move |children, window, _| {
        let view = scroll.bounds();
        let Some(row) = children.get(ix).filter(|_| reveal.get() && view.size.height > px(0.)) else { return };
        reveal.set(false);
        // (Wholly in view already: it stays where it is. Else its top, a little under the edge.)
        if row.top() >= view.top() && row.bottom() <= view.bottom() {
            return;
        }
        let offset = scroll.offset();
        scroll.set_offset(gpui::point(offset.x, offset.y - (row.top() - view.top()) + space::S2));
        window.refresh();
    })
}
