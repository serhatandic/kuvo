//! An integration signed in on each computer (#5457). Each computer keeps its own sign-in, so the
//! integration's sheet is its computers: a row for each, with the box's words for where it stands and
//! the box's actions for what can be done there; Sign In on All goes through them in turn; a computer
//! that comes back asks to be signed in. The box says every word of status and every action
//! (`signIns`, `signedIn`, `checklistActions`, `reminders`); this draws them and sends what you do.
//! The few words of the app's own are the introduction after an integration is added, and the
//! buttons that close, skip or cancel.

use super::*;
use kuvo_box::marketplace::{Current, Reminder, SignInAll, SignInRow, SignInStep};

/// What the open integration's sheet holds beyond its details.
#[derive(Default)]
pub(super) struct Checklist {
    /// The sheet was opened as the integration was added: it says what the computers are for.
    pub just_added: bool,
    /// A computer whose sign-in starts as the details arrive (a returning computer's reminder).
    pub start_on: Option<String>,
    /// The computer a single sign-in is for, while its page is open.
    pub signing_on: Option<String>,
    /// Sign In on All, while it goes through the computers.
    pub all: Option<AllRun>,
    /// A token being typed on one computer's row.
    pub token: Option<TokenAsk>,
    /// The name being changed.
    pub rename: Option<Entity<TextField>>,
    /// Remove asked: where it goes (the scope picked).
    pub removing: Option<String>,
    /// What to do once the details are read (a shot's state).
    pub begin: Begin,
    /// Connected on a box that keeps sign-ins per computer: stays open for the checklist, unless the
    /// integration turns out to have none (it asks for no sign-in).
    pub close_if_plain: bool,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Begin {
    #[default]
    Nothing,
    /// Sign In on All, as pressed.
    All,
    /// The token form of this computer's row.
    Token,
    /// The name being changed.
    Rename,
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
                .map(|row| RowWords { computer: row.computer.clone(), name: row.name.clone(), words: row.words.clone(), line: row.line.clone(), actions: row.actions.iter().map(|action| action.title.clone()).collect() })
                .collect(),
            sign_in_all: item.checklist_action("sign-in-all").map(|action| action.title.clone()),
        })
    }

    /// The reminders over the list, in the box's words: the computer and what it says.
    pub fn reminder_words(&self) -> Vec<(String, String)> {
        match &self.market {
            Reading::Ready(market) => market.reminders.iter().map(|reminder| (reminder.computer.clone(), reminder.words.clone())).collect(),
            _ => Vec::new(),
        }
    }

    fn checklist_state(&self) -> Option<&Checklist> {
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
    fn sheet_item(&self) -> Option<&MarketItem> {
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
        let (added, start, begin) = (state.just_added, state.start_on.take(), std::mem::take(&mut state.begin));
        if !has_rows {
            // (Added, and it asks for nothing: no sheet to sign in on.)
            if added && self.sheet_item().is_some() && self.sheet_problem.is_none() {
                self.close_sheet(cx);
            }
            return;
        }
        if let Some(computer) = start {
            self.start_row(&computer, window, cx);
        }
        match begin {
            Begin::Nothing => {}
            Begin::All => {
                let title = self.sheet_item().and_then(|item| item.checklist_action("sign-in-all")).map(|action| action.title.clone()).unwrap_or_default();
                self.sign_in_all(title, window, cx);
            }
            Begin::Token => {
                let here = self.here_key().unwrap_or_default();
                if let Some(row) = self.row_of(&here)
                    && let Some(action) = row.actions.iter().find(|action| action.form.is_some()).cloned()
                {
                    self.row_action(&row, &action, window, cx);
                }
            }
            Begin::Rename => self.start_rename(window, cx),
        }
    }

    #[cfg(feature = "stand-in")]
    /// A shot's state (`market-fleet-<step>`): an integration's sheet of computers, as it is as it's
    /// added, while it goes through the computers, afterwards, asking where to remove it.
    pub fn sample_fleet(&mut self, slug: &str, window: &mut Window, cx: &mut Context<Self>) {
        let step = slug.trim_start_matches("market-fleet-");
        let (app, just_added, begin, removing) = match step {
            "1-add" => {
                self.open_add(window, cx);
                self.type_add("https://mcp.cloudflare.com/mcp", cx);
                return;
            }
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
        self.open_app(app, None, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.just_added = just_added;
            state.begin = begin;
            state.removing = removing;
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
    fn reread_details(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        let (client, id) = (self.client.clone(), sheet.id.clone());
        let wanted = id.clone();
        let read = cx.background_executor().spawn(async move { client.marketplace_app(&wanted) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                let mut plain = false;
                if let Some(Sheet::App(sheet)) = &mut this.sheet
                    && sheet.id == id
                    && let Ok(details) = read
                {
                    plain = sheet.checklist.close_if_plain && details.item.sign_ins.is_empty();
                    sheet.checklist.close_if_plain = false;
                    sheet.details = Reading::Ready(details);
                }
                if plain {
                    this.close_sheet(cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Starts the sign-in the box offers on one computer (not one that asks for a token).
    fn start_row(&mut self, computer: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.row_of(computer) else { return };
        let Some(action) = row.actions.iter().find(|action| matches!(action.id.as_str(), "sign-in" | "try-again") && action.enabled && action.form.is_none()).cloned() else { return };
        self.row_action(&row, &action, window, cx);
    }

    /// What a row's action does: a token form opens under it; the others go to the box.
    pub(super) fn row_action(&mut self, row: &SignInRow, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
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
        let (id, computer, action_id) = (sheet.id.clone(), row.computer.clone(), action.id.clone());
        let on = computer.clone();
        let asked = id.clone();
        self.run(
            move |client| client.app_sign_in_on(&id, &action_id, &computer, None),
            move |this, done, window, cx| match done {
                Ok(Connected::SignIn(sign_in)) if !this.still_on(&asked) => {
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
                Err(error) => {
                    this.sheet_problem = Some(kuvo_box::accounts::said(&error));
                    this.reread_app(cx);
                }
            },
            window,
            cx,
        );
    }

    /// Whether the open sheet is still the one of integration `id`.
    fn still_on(&self, id: &str) -> bool {
        matches!(&self.sheet, Some(Sheet::App(sheet)) if sheet.id == id)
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
        let Some(Sheet::App(sheet)) = &self.sheet else { return };
        if sheet.checklist.all.is_some() {
            return;
        }
        let id = sheet.id.clone();
        let asked = id.clone();
        self.run(
            move |client| client.sign_in_all(&id, SignInStep::Start),
            move |this, started, window, cx| match started {
                Ok(all) if !this.still_on(&asked) => {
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
        let Some(Sheet::App(sheet)) = &mut self.sheet else { return false };
        if !running {
            let state = &mut sheet.checklist;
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
        sheet.checklist.all = Some(AllRun { attempt: all.attempt, title, current: all.current, opened, skip });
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
    fn stop_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    pub(super) fn finished_here(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_callback(cx);
        if self.checklist_state().is_some_and(|state| state.all.is_some()) {
            // (The run asks the box what's next.)
            self.reread_app(cx);
            return;
        }
        self.connected(window, cx);
    }

    // ---- Rename and remove ----

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.sheet_item() else { return };
        let name = item.title.clone();
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).bare().submits_on_enter(true);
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

    fn stop_rename(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.checklist_mut() {
            state.rename = None;
        }
        cx.notify();
    }

    fn save_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn ask_remove(&mut self, action: &MarketAction, window: &mut Window, cx: &mut Context<Self>) {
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
        let id = sheet.id.clone();
        let everywhere = scope == "all";
        self.run(
            move |client| client.remove_marketplace_app_from(&id, &scope),
            move |this, done, _, cx| match done {
                Ok(_) if everywhere => {
                    this.close_sheet(cx);
                    this.read_now(cx);
                }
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
        let c = cx.theme().colors.clone();
        let title = words.as_ref().map(|confirm| confirm.title.clone()).unwrap_or_else(|| action.title.clone());
        let button = words.map(|confirm| confirm.button).filter(|button| !button.is_empty()).unwrap_or_else(|| "Remove".into());
        let radios: Vec<AnyElement> = action
            .scopes
            .iter()
            .map(|choice| {
                let on = choice.id == scope;
                let picked = choice.id.clone();
                div()
                    .id(SharedString::from(format!("market-remove-scope-{}", choice.id)))
                    .debug_selector({
                        let id = choice.id.clone();
                        move || format!("market-remove-scope-{id}")
                    })
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .py(space::S1)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(state) = this.checklist_mut() {
                            state.removing = Some(picked.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(14.))
                            .flex_none()
                            .rounded(radius::PILL)
                            .border_1()
                            .border_color(if on { c.primary } else { c.border_strong })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(on, |d| d.bg(c.primary).child(div().size(px(6.)).rounded(radius::PILL).bg(c.text_on_primary))),
                    )
                    .child(div().text_ui(TypeSize::Small).text_color(c.text).child(choice.title.clone()))
                    .into_any_element()
            })
            .collect();
        let choice = div().flex().flex_col().gap(px(2.)).children(radios).into_any_element();
        let card = crate::settings::page::confirm_card_parts(
            crate::settings::page::ConfirmIds { card: "market-confirm", cancel: "market-confirm-cancel", go: "market-confirm-go", calm: false },
            &self.confirm_focus,
            (title, div().into_any_element(), button),
            Some(choice),
            cx.listener(|this, _: &ClickEvent, _, cx| {
                if let Some(state) = this.checklist_mut() {
                    state.removing = None;
                }
                cx.notify();
            }),
            cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    if let Some(state) = this.checklist_mut() {
                        state.removing = None;
                    }
                    cx.notify();
                }
            }),
            cx.listener(|this, _: &ClickEvent, window, cx| this.remove_scoped(window, cx)),
            cx,
        );
        let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
            if let Some(state) = this.checklist_mut() {
                state.removing = None;
            }
            cx.notify();
        });
        Some(crate::settings::page::sheet(card, dismiss, cx))
    }

    // ---- A returning computer ----

    /// Sign in on the computer that came back, for the first integration it's missing (what's still
    /// missing is said again by the box).
    fn reminder_sign_in(&mut self, reminder: &Reminder, window: &mut Window, cx: &mut Context<Self>) {
        let Some(first) = reminder.integrations.first() else { return };
        self.open_app(&first.id.clone(), None, window, cx);
        if let Some(state) = self.checklist_mut() {
            state.start_on = Some(reminder.computer.clone());
        }
    }

    /// "Later": the reminder goes, and isn't raised again for this return.
    fn dismiss_reminder(&mut self, computer: &str, cx: &mut Context<Self>) {
        if let Reading::Ready(market) = &mut self.market {
            market.reminders.retain(|reminder| reminder.computer != computer);
        }
        let (client, computer) = (self.client.clone(), computer.to_owned());
        let task = cx.background_executor().spawn(async move { client.dismiss_sign_in_reminder(&computer) });
        cx.spawn(async move |this, cx| {
            let _ = task.await;
            this.update(cx, |this, cx| this.read_now(cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// The reminders of computers that are back, over the list: the box's words, and its two actions.
    pub(super) fn reminders(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        if self.section != Section::Apps {
            return Vec::new();
        }
        let Reading::Ready(market) = &self.market else { return Vec::new() };
        let reminders = market.reminders.clone();
        let c = cx.theme().colors.clone();
        reminders
            .into_iter()
            .map(|reminder| {
                let key = reminder.computer.clone();
                let selector = format!("market-reminder-{key}");
                let go = reminder.actions.iter().find(|action| action.id == "sign-in").cloned();
                let later = reminder.actions.iter().find(|action| action.id == "later").cloned();
                let (for_go, for_later) = (reminder.clone(), reminder.computer.clone());
                div()
                    .debug_selector(move || selector)
                    .px(space::S4)
                    .py(space::S3)
                    .rounded(radius::CARD)
                    .border_1()
                    .border_color(c.border)
                    .bg(c.card)
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(Icon::new(IconName::Computer).size(IconSize::Nav).color(c.accent))
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(reminder.words.clone()))
                    .children(later.map(|action| {
                        Button::new(SharedString::from(format!("market-reminder-later-{for_later}")), action.title).ghost().size(ButtonSize::Small).on_click({
                            let key = for_later.clone();
                            cx.listener(move |this, _, _, cx| this.dismiss_reminder(&key, cx))
                        })
                    }))
                    .children(go.map(|action| {
                        Button::new(SharedString::from(format!("market-reminder-go-{key}")), action.title).primary().size(ButtonSize::Small).on_click(cx.listener(move |this, _, window, cx| this.reminder_sign_in(&for_go, window, cx)))
                    }))
                    .into_any_element()
            })
            .collect()
    }

    // ---- The sheet ----

    /// One computer's row: its name, the box's words for where its sign-in stands, and what the box
    /// lets you do there.
    fn computer_row(&mut self, row: &SignInRow, last: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let Some(Sheet::App(sheet)) = &self.sheet else { return Vec::new() };
        let state = &sheet.checklist;
        let running = state.all.is_some();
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
            "cant-keep" | "vault-locked" => (c.warning, c.text_muted),
            _ => (c.text_faint, c.text_muted),
        };
        let key = row.computer.clone();
        let words = if row.state == "signing-in" {
            div()
                .flex()
                .items_center()
                .gap(space::S1_5)
                .child(kuvo_ui::small::spinner(SharedString::from(format!("market-signin-spinner-{key}")), IconSize::Indicator, c.accent))
                .child(div().text_ui(TypeSize::Caption).text_color(words_color).child(row.words.clone()))
                .into_any_element()
        } else {
            div().flex().items_center().gap(space::S1_5).child(div().size(px(6.)).rounded(radius::PILL).bg(dot)).child(div().text_ui(TypeSize::Caption).text_color(words_color).child(row.words.clone())).into_any_element()
        };
        let busy = self.working || running || page_open;
        let trailing: Option<AnyElement> = if turn {
            Some(Button::new(SharedString::from(format!("market-signin-skip-{key}")), "Skip").ghost().size(ButtonSize::Small).disabled(self.working).on_click(cx.listener(|this, _, window, cx| this.skip_current(window, cx))).into_any_element())
        } else if single {
            Some(Button::new(SharedString::from(format!("market-signin-cancel-{key}")), "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.cancel_row(cx))).into_any_element())
        } else if row.removed_here {
            None
        } else if row.state == "signed-in" {
            let actions = row.actions.clone();
            if actions.is_empty() || running || page_open {
                None
            } else {
                let trigger = Button::icon_only(SharedString::from(format!("market-signin-more-{key}")), IconName::More, "More").ghost().size(ButtonSize::Small).into_any_element();
                let (view, row) = (cx.entity().downgrade(), row.clone());
                Some(
                    PopoverMenu::new(SharedString::from(format!("market-signin-menu-{key}")), trigger, move |_, cx| {
                        let (view, row) = (view.clone(), row.clone());
                        cx.new(|cx| {
                            let mut menu = Menu::new(cx).width(px(200.));
                            for action in row.actions.iter().cloned() {
                                let (view, row) = (view.clone(), row.clone());
                                let mut entry = MenuEntry::new(action.title.clone()).disabled(!action.enabled);
                                if action.destructive() || action.id == "sign-out" {
                                    entry = entry.destructive();
                                }
                                menu = menu.entry(entry.on_select(move |window, cx| {
                                    view.update(cx, |this, cx| this.row_action(&row, &action, window, cx)).ok();
                                }));
                            }
                            menu
                        })
                    })
                    .into_any_element(),
                )
            }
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
        let mut out = vec![
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .min_h(px(52.))
                .py(space::S2)
                .when(!last, |d| d.border_b_1().border_color(c.border))
                .flex()
                .items_center()
                .gap(space::S3)
                .child(div().size(px(28.)).flex_none().rounded(radius::NAV).bg(c.sunken).border_1().border_color(c.border).flex().items_center().justify_center().child(Icon::new(IconName::Computer).size(IconSize::XSmall).color(c.icon)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(space::S1_5)
                                .child(div().text_role(TextRole::RowTitle).text_color(c.text).child(row.name.clone())),
                        )
                        // (Not answering: the box's line on its own row, in place of its away
                        // words, so the others don't look stale.)
                        .when(stale.is_none(), |d| d.child(words).children(nonempty(&row.line).map(|line| div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(line))))
                        .children(stale),
                )
                .children(trailing)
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
        out
    }

    /// The sheet of an integration that is signed in on each computer: its head says what it is once,
    /// then a row for every computer; Sign In on All is the one primary, and removing sits apart.
    pub(super) fn checklist_sheet(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::App(sheet)) = &self.sheet else { return None };
        let Reading::Ready(details) = &sheet.details else { return None };
        let item = details.item.clone();
        let c = cx.theme().colors.clone();
        let state = &sheet.checklist;
        let page_open = sheet.sign_in.is_some() && state.all.is_none();
        let (just_added, rename, running, run_title) = (state.just_added, state.rename.clone(), state.all.is_some(), state.all.as_ref().map(|run| run.title.clone()));
        let tile = self.tile(Section::Apps, &item, 44., cx);
        let line = nonempty(&item.host).or_else(|| nonempty(&item.address)).unwrap_or_else(|| item.summary.clone());
        let can_rename = item.checklist_action("rename").is_some();
        let name: AnyElement = match rename {
            Some(field) => div()
                .flex()
                .items_center()
                .gap(space::S2)
                .child(div().flex_1().min_w_0().child(self.input("market-rename-field".into(), &field, false, cx)))
                .child(Button::new("market-rename-save", "Save").size(ButtonSize::Small).primary().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.save_rename(window, cx))))
                .child(Button::new("market-rename-cancel", "Cancel").size(ButtonSize::Small).ghost().on_click(cx.listener(|this, _, _, cx| this.stop_rename(cx))))
                .into_any_element(),
            None => div()
                .flex()
                .items_center()
                .gap(space::S1)
                .child(div().debug_selector(|| "market-app-name".into()).min_w_0().truncate().text_ui(TypeSize::Title).medium().text_color(c.text).child(item.title.clone()))
                .when(can_rename, |d| d.child(Button::icon_only("market-rename", IconName::Pencil, "Rename").ghost().size(ButtonSize::Small).icon_color(c.text_faint).on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)))))
                .into_any_element(),
        };
        let head = div()
            .flex_none()
            .px(space::S5)
            .pt(space::S5)
            .pb(space::S4)
            .flex()
            .items_start()
            .gap(space::S3)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S3)
                    .child(tile)
                    .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(name).child(div().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(line))),
            )
            .child(Button::icon_only("market-sheet-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx))))
            .into_any_element();
        let mut body = Vec::new();
        if just_added {
            body.push(
                div()
                    .debug_selector(|| "market-signins-intro".into())
                    .text_ui(TypeSize::Small)
                    .text_color(c.text_muted)
                    .child(format!("{} is on all your computers now. Each one signs in on its own, so its agents can use it. Your browser opens here for each; the sign-in goes to that computer.", item.title))
                    .into_any_element(),
            );
        }
        let rows: Vec<SignInRow> = item.sign_ins.clone();
        let mut list = Vec::new();
        for (ix, row) in rows.iter().enumerate() {
            list.extend(self.computer_row(row, ix + 1 == rows.len(), cx));
        }
        body.push(
            div()
                .flex()
                .flex_col()
                .gap(space::S1)
                .children(item.signed_in.as_ref().filter(|signed| !signed.words.is_empty()).map(|signed| div().debug_selector(|| "market-signed-in".into()).child(self.label(signed.words.clone(), cx))))
                .child(div().debug_selector(|| "market-signins".into()).flex().flex_col().children(list))
                .into_any_element(),
        );
        let mut left = Vec::new();
        if let Some(action) = item.checklist_action("remove").cloned() {
            left.push(Button::new("market-remove-open", action.title.clone()).ghost().disabled(self.working).on_click(cx.listener(move |this, _, window, cx| this.ask_remove(&action, window, cx))).into_any_element());
        }
        // (One computer: its own row's Sign In is the same thing.)
        let all = item.checklist_action("sign-in-all").cloned().filter(|_| item.sign_ins.len() > 1);
        let mut buttons = Vec::new();
        if running {
            buttons.push(Button::new("market-signin-all-stop", "Finish Later").on_click(cx.listener(|this, _, window, cx| this.stop_all(window, cx))).into_any_element());
            buttons.push(Button::new("market-signin-all", run_title.unwrap_or_default()).primary().loading(true).into_any_element());
        } else {
            let done = if just_added && all.is_some() { "Later" } else { "Done" };
            let primary_done = all.is_none();
            let mut button = Button::new("market-signin-done", done).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx)));
            if primary_done {
                button = button.primary();
            }
            buttons.push(button.into_any_element());
            if let Some(action) = all {
                let title = action.title.clone();
                buttons.push(Button::new("market-signin-all", action.title).primary().disabled(!action.enabled || self.working || page_open).on_click(cx.listener(move |this, _, window, cx| this.sign_in_all(title.clone(), window, cx))).into_any_element());
            }
        }
        Some(self.frame_parts("market-app-sheet", 600., head, body, left, buttons, None, cx))
    }
}
