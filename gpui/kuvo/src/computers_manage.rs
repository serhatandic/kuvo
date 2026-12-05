//! What's done with your computers from their pages beyond a button the box offers: a name edited in
//! place, who leads your setup (its main computer, `kuvo/setup`, changed through
//! `kuvo/setup/handover`), and removing one (`kuvo/computers/<key>/unlink` or `…/unlink-and-wipe`;
//! for the main computer, the box hands its role over first), with what the box says of it after. Every decision is the box's: what
//! it offers (`actions`, and on `remove` the removals it allows), what its Kuvo answers
//! (`features`), and how a change went. An action a computer's Kuvo doesn't answer isn't drawn at
//! all.

use gpui::{AnyElement, AppContext as _, Entity, Context, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::accounts::said;
use kuvo_box::areas::{Computer, ComputerRemoval, RemovalSheet, RemovalStarted, Removals};
use kuvo_box::setup::{SetupLeadershipReply, SetupOffer, SetupView};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    text_field::{TextField, TextFieldEvent},
    theme::{radius, space},
};

use super::{ComputersEvent, ComputersView, Tone, What, standing, tile};

/// A sheet over the page.
#[derive(Clone, Debug, PartialEq)]
pub enum Sheet {
    /// Change the main computer, `picked` the one chosen.
    Lead { picked: Option<String> },
    /// Remove a computer from your setup: unlinked, or unlinked and wiped, as the box allows.
    Remove { key: String, wipe: bool },
    /// Remove the only computer of your setup, as the box says it is: it's wiped.
    RemoveLast { key: String },
    /// Remove Kuvo from a computer (#5111), as its own box describes it (`plan`, none while it's
    /// read; its refusal to say): neither choice picked until one is, the box ticked to delete
    /// uncommitted work where All Data would, and how it's going.
    RemoveKuvo { key: String, plan: Option<Result<RemovalSheet, String>>, choice: Option<String>, discard: bool, stage: Stage },
    /// A computer that's away: unlinked now, its files left alone, never wiped later.
    UnlinkAway { key: String },
}

/// How Remove Kuvo stands, once asked.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Choosing,
    /// The box took it, in its words; it's going.
    Removing(RemovalStarted),
    /// The computer stopped answering: it's done.
    Done,
}

/// One computer a leadership sheet offers.
struct Candidate {
    key: String,
    name: String,
    detail: String,
}

/// What a computer's Kuvo answers (`features`): none where it didn't say.
fn has(computer: &Computer, feature: &str) -> bool {
    computer.features.as_ref().is_some_and(|features| features.iter().any(|has| has == feature))
}

/// Remove Kuvo's button goes only with a choice picked that can be done, and, where All Data
/// would delete uncommitted work, its box ticked.
fn ready_to_remove(plan: &RemovalSheet, choice: Option<&str>, discard: bool) -> bool {
    plan.why.is_none()
        && choice.is_some_and(|choice| plan.choice(choice).is_some_and(|each| each.why.is_none()))
        && (choice != Some("all") || plan.uncommitted.is_empty() || discard)
}

/// The words a removal comes to, as the box said how it stands: a title, more where there's more,
/// and its tone. `again`: it didn't finish, and asking again goes on with it.
fn removal_words(name: &str, removal: &ComputerRemoval) -> (String, String, Tone, bool) {
    let message = removal.message.clone().unwrap_or_default();
    match removal.state() {
        None | Some("unlinked") => (format!("{name} was removed from your setup"), message, Tone::Info, false),
        Some("wipe-pending") => (format!("{name} was removed from your setup"), if message.is_empty() { "Kuvo there is wiped the next time it comes online.".into() } else { message }, Tone::Waiting, false),
        Some("wiped") => (format!("{name} was removed and wiped"), message, Tone::Info, false),
        // (The main computer: the box hands its role over first, and the new main removes it.)
        Some("handing-over") => (format!("Removing {name}…"), message, Tone::Busy, false),
        Some("saving" | "moving" | "exporting") => (format!("Removing {name}…"), if message.is_empty() { "Your computers are saving the change. It shows here once it’s saved.".into() } else { message }, Tone::Busy, false),
        Some(_) => (format!("Removing {name} didn’t finish"), message, Tone::Attention, true),
    }
}

impl ComputersView {
    /// Reads your setup again (off this thread in the app); a box that doesn't say leaves no roles
    /// drawn.
    pub(super) fn read_setup(&mut self, cx: &mut Context<Self>) {
        // (Asked only of a box that says it answers it: an older one, or one held for its update,
        // is asked nothing more.)
        if !has(&self.this(), "setup") {
            self.setup = None;
            self._setup_read = None;
            return;
        }
        let client = self.client.clone();
        if !self.live {
            self.setup = client.setup_view().ok();
            return;
        }
        self._setup_read = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.setup_view() }).await;
            this.update(cx, |this, cx| {
                let setup = read.ok();
                if this.setup != setup {
                    this.setup = setup;
                    this.rebuild(cx);
                }
            })
            .ok();
        }));
    }

    /// Your setup where it has more than one computer to lead.
    fn led(&self) -> Option<&SetupView> {
        self.setup.as_ref().filter(|setup| setup.is_set_up() && setup.computers.len() > 1)
    }

    /// A computer of yours by key, as the list has it (the one this window shows, named as it is).
    fn listed(&self, key: &str) -> Option<Computer> {
        let this = self.this();
        if this.key == key {
            return Some(this);
        }
        self.other(key)
    }

    fn setup_name(&self, key: &str) -> String {
        self.listed(key).map(|computer| computer.name).or_else(|| self.led().and_then(|setup| setup.member(key)).map(|member| member.name.clone())).unwrap_or_default()
    }

    /// Whom Change Main Computer offers: your setup's computers but its main one, reached and
    /// answering the hand-over (`setup.handover`). Those that can't be chosen now aren't offered.
    fn candidates(&self) -> Vec<Candidate> {
        let Some(setup) = self.led() else { return Vec::new() };
        setup
            .computers
            .iter()
            .filter(|member| Some(member.key.as_str()) != setup.primary_key())
            .filter_map(|member| {
                let computer = self.listed(&member.key)?;
                let reached = computer.here || computer.reach == "connected";
                (reached && has(&computer, "setup.handover")).then(|| Candidate { key: member.key.clone(), name: computer.name.clone(), detail: standing(&computer) })
            })
            .collect()
    }

    /// Whether the box this window shows changes the main computer (`setup.handover`), and
    /// there's someone to change to.
    fn leads(&self) -> bool {
        has(&self.this(), "setup.handover") && !self.candidates().is_empty()
    }

    /// What the box says where your main computer can't do its part now.
    pub(super) fn leadership_warning(&self) -> Option<String> {
        self.led()?.leadership_warning.clone()
    }

    /// Whether `key` can be made the main computer from here: the box this window shows hands the
    /// role over (`setup.handover`), and it's one it can hand it to.
    pub(super) fn can_be_main(&self, key: &str) -> bool {
        self.leads() && self.candidates().iter().any(|candidate| candidate.key == key)
    }

    // MARK: Renaming

    /// Its name, as a field in its page's head, all of it picked.
    pub(super) fn start_rename(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(computer) = self.listed(key) else { return };
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).placeholder("Name").submits_on_enter(true);
            field.set_text(computer.name.clone(), cx);
            let all = 0..field.text().len();
            field.select_range(all, cx);
            field
        });
        self._rename_typed = Some(cx.subscribe(&field, |this: &mut ComputersView, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Submit(_) => this.save_rename(cx),
            TextFieldEvent::Cancel => this.cancel_rename(cx),
            TextFieldEvent::Changed => {}
        }));
        self.focus_rename = true;
        self.problem = None;
        self.renaming = Some((key.to_owned(), field));
        self.rebuild(cx);
    }

    pub(super) fn cancel_rename(&mut self, cx: &mut Context<Self>) {
        self.renaming = None;
        self.rename_busy = None;
        self._rename_typed = None;
        self.rebuild(cx);
    }

    /// Asks the box to name it so (it hands it to the box that writes its record); a refusal is
    /// shown in its words, the field left as typed.
    pub(super) fn save_rename(&mut self, cx: &mut Context<Self>) {
        let Some((key, field)) = self.renaming.clone() else { return };
        if self.rename_busy.is_some() {
            return;
        }
        let name = field.read(cx).text().trim().to_owned();
        let unchanged = self.listed(&key).is_some_and(|computer| computer.name == name);
        if name.is_empty() || unchanged {
            return self.cancel_rename(cx);
        }
        let client = self.client.clone();
        let on = self.shown.clone();
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<()>, cx: &mut Context<ComputersView>| {
            this.rename_busy = None;
            match done {
                Ok(()) => {
                    this.renaming = None;
                    this._rename_typed = None;
                    this.read_setup(cx);
                    cx.emit(ComputersEvent::ReadAgain);
                }
                Err(error) => this.problem = Some((on, said(&error))),
            }
            this.rebuild(cx);
        };
        let work = move || client.rename_computer_with_receipt(&key, &name).map(|_| ());
        if !self.live {
            let done = work();
            return then(self, done, cx);
        }
        self.rename_busy = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
        self.rebuild(cx);
    }

    // MARK: Sheets

    /// The removals the box allows for `key` (`removal` on its `remove` action): none where it
    /// doesn't say.
    fn removals(&self, key: &str) -> Option<Removals> {
        self.listed(key)?.actions.into_iter().find(|action| action.id == "remove" && action.why.is_none())?.removal
    }

    /// Remove…: the sheet for the removals the box allows, the last computer's where it says it's
    /// that (wiped); nothing where it allows none.
    pub fn open_removal(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(computer) = self.listed(key) else { return };
        // (A rented sandbox is cancelled, never removed: an older box may still offer Remove.)
        if computer.sandbox.is_some() {
            return self.cancel_sandbox(key, cx);
        }
        let away = !computer.here && computer.reach == "away";
        // (A computer that's away is unlinked now and never left a wipe for later; one whose
        // Kuvo describes its removal gets the one Remove sheet, from its own box.)
        if away {
            if self.removals(key).is_some_and(|removals| removals.unlinks()) {
                self.sheet = Some(Sheet::UnlinkAway { key: key.to_owned() });
                self.open_sheet(cx);
            }
            return;
        }
        if has(&computer, "remove-kuvo") {
            self.sheet = Some(Sheet::RemoveKuvo { key: key.to_owned(), plan: None, choice: None, discard: false, stage: Stage::Choosing });
            self.open_sheet(cx);
            return self.read_removal(cx);
        }
        let Some(removals) = self.removals(key) else { return };
        self.sheet = Some(if removals.last {
            Sheet::RemoveLast { key: key.to_owned() }
        } else if removals.unlinks() || removals.wipes() {
            Sheet::Remove { key: key.to_owned(), wipe: !removals.unlinks() }
        } else {
            return;
        });
        self.open_sheet(cx);
    }

    /// The box of your computer `key`, as this window reaches it.
    fn reach_box(&self, key: &str) -> Option<BoxClient> {
        self.client.computer(&self.listed(key)?)
    }

    /// A rented sandbox's Cancel Sandbox, as its page offers it (asked first, its export on the
    /// page once it ends); where its page offers none (a granted or ended plan), its page alone,
    /// which says why.
    pub fn cancel_sandbox(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(computer) = self.listed(key) else { return };
        let (quiet, _) = self.quiet_actions(&computer, None);
        if let Some(Ok(act)) = quiet.into_iter().find(|quiet| quiet.key == What::CancelSandbox.row()).map(|quiet| quiet.act) {
            self.manage(act, cx);
        }
    }

    /// The place in the sidebar that shows `key`'s page.
    pub fn place_of(&self, key: &str) -> String {
        if self.this().key == key { "this".into() } else { format!("computer:{key}") }
    }

    /// Reads what removing Kuvo from the computer of the sheet open does, from its own box.
    fn read_removal(&mut self, cx: &mut Context<Self>) {
        let Some(Sheet::RemoveKuvo { key, .. }) = &self.sheet else { return };
        let key = key.clone();
        let Some(client) = self.reach_box(&key) else {
            return self.removal_read(&key, Err("This app doesn’t reach it now.".into()), cx);
        };
        let read = move || client.removal_sheet().map_err(|error| said(&error));
        if !self.live {
            let plan = read();
            return self.removal_read(&key, plan, cx);
        }
        self.sheet_busy = Some(cx.spawn(async move |this, cx| {
            let plan = cx.background_executor().spawn(async move { read() }).await;
            this.update(cx, |this, cx| {
                this.sheet_busy = None;
                this.removal_read(&key, plan, cx);
            })
            .ok();
        }));
    }

    fn removal_read(&mut self, asked: &str, read: Result<RemovalSheet, String>, cx: &mut Context<Self>) {
        if let Some(Sheet::RemoveKuvo { key, plan, .. }) = &mut self.sheet
            && key == asked
        {
            *plan = Some(read);
            cx.notify();
        }
    }

    /// Asks the computer's box again, while its removal goes, until it stops answering (done) or
    /// says it stopped (its words, the sheet open again to choose).
    fn follow_removal(&mut self, key: String, cx: &mut Context<Self>) {
        let Some(client) = self.reach_box(&key) else {
            return self.removal_stopped("This app doesn’t reach it now, so how the removal goes can’t be shown. Look again once it’s back.".into(), cx);
        };
        self.sheet_busy = Some(cx.spawn(async move |this, cx| {
            // (Done once the box said it was removing and then stopped answering, twice running:
            // it left your setup, and Kuvo stopped there. Anything else ends with its words.)
            let (mut seen, mut quiet, mut asked) = (false, 0, 0);
            let outcome = loop {
                cx.background_executor().timer(std::time::Duration::from_millis(1500)).await;
                asked += 1;
                let client = client.clone();
                match cx.background_executor().spawn(async move { client.removal_sheet() }).await {
                    Ok(plan) if plan.problem.is_some() => break Err(plan.problem.unwrap_or_default()),
                    Ok(plan) if plan.state.as_deref() == Some("removing") => {
                        seen = true;
                        quiet = 0;
                    }
                    Ok(_) => break Err("It stopped removing Kuvo without saying why. Choose again to go on with it.".into()),
                    Err(_) if seen => {
                        quiet += 1;
                        if quiet >= 2 {
                            break Ok(());
                        }
                    }
                    Err(error) => break Err(format!("It stopped answering before it said the removal had begun: {}", said(&error))),
                }
                // (Ten minutes at most: leaving the setup and a backup take a while, not longer.)
                if asked > 400 {
                    break Err("It hasn’t finished in ten minutes. Look again later.".into());
                }
            };
            this.update(cx, |this, cx| match outcome {
                Ok(()) => {
                    if let Some(Sheet::RemoveKuvo { key: open, stage, .. }) = &mut this.sheet
                        && *open == key
                    {
                        *stage = Stage::Done;
                    }
                    this.sheet_busy = None;
                    cx.emit(ComputersEvent::ReadAgain);
                    cx.notify();
                }
                Err(problem) => this.removal_stopped(problem, cx),
            })
            .ok();
        }));
        cx.notify();
    }

    /// Remove Kuvo's sheet back to its choices, closable, with what stopped it.
    fn removal_stopped(&mut self, problem: String, cx: &mut Context<Self>) {
        if let Some(Sheet::RemoveKuvo { stage, .. }) = &mut self.sheet {
            *stage = Stage::Choosing;
        }
        self.sheet_busy = None;
        self.sheet_problem = Some(problem);
        cx.notify();
    }

    pub(super) fn open_lead(&mut self, sheet: Sheet, cx: &mut Context<Self>) {
        let Sheet::Lead { picked } = sheet else { return };
        let candidates = self.candidates();
        // (Picked: the one asked for, else the first.)
        let picked = picked.filter(|key| candidates.iter().any(|candidate| &candidate.key == key)).or_else(|| candidates.first().map(|candidate| candidate.key.clone()));
        self.sheet = Some(Sheet::Lead { picked });
        self.open_sheet(cx);
    }

    fn open_sheet(&mut self, cx: &mut Context<Self>) {
        self.sheet_problem = None;
        self.sheet_busy = None;
        self.focus_sheet = true;
        cx.notify();
    }

    fn close_sheet(&mut self, cx: &mut Context<Self>) {
        self.sheet = None;
        self.sheet_busy = None;
        self.sheet_problem = None;
        cx.notify();
    }

    /// Goes ahead with the sheet open: asks the box, and says what it said.
    fn go(&mut self, cx: &mut Context<Self>) {
        if self.sheet_busy.is_some() {
            return;
        }
        let Some(sheet) = self.sheet.clone() else { return };
        let client = self.client.clone();
        match sheet {
            Sheet::Lead { picked: Some(picked) } => {
                let Some(epoch) = self.setup.as_ref().and_then(|setup| setup.epoch) else { return };
                let work = move || client.hand_over_setup(&picked, epoch);
                self.run_sheet(work, |this, _: SetupLeadershipReply, cx| {
                    this.close_sheet(cx);
                    this.read_setup(cx);
                    cx.emit(ComputersEvent::ReadAgain);
                }, cx);
            }
            Sheet::Lead { picked: None, .. } => {}
            Sheet::RemoveKuvo { key, plan: Some(Ok(plan)), choice: Some(choice), discard, stage: Stage::Choosing } => {
                let all = choice == "all";
                if all && !plan.uncommitted.is_empty() && !discard {
                    return;
                }
                let Some(target) = self.reach_box(&key) else { return };
                let count = (all && !plan.uncommitted.is_empty()).then_some(plan.uncommitted.len());
                let work = move || target.remove_kuvo(&choice, count);
                self.run_sheet(work, move |this, started: RemovalStarted, cx| {
                    if let Some(Sheet::RemoveKuvo { stage, .. }) = &mut this.sheet {
                        *stage = Stage::Removing(started);
                    }
                    if this.live {
                        this.follow_removal(key.clone(), cx);
                    }
                    cx.notify();
                }, cx);
            }
            Sheet::RemoveKuvo { stage: Stage::Done, .. } => self.close_sheet(cx),
            Sheet::UnlinkAway { key } => {
                let name = self.setup_name(&key);
                let asked = key.clone();
                let work = move || client.unlink_computer(&asked, false);
                self.run_sheet(work, move |this, removal: ComputerRemoval, cx| {
                    this.sheet = None;
                    let (title, words, tone, _) = removal_words(&name, &removal);
                    this.removed = Some((title, words, tone));
                    this.read_setup(cx);
                    cx.emit(ComputersEvent::ReadAgain);
                    cx.emit(ComputersEvent::Select(None));
                    this.rebuild(cx);
                }, cx);
            }
            Sheet::Remove { ref key, .. } | Sheet::RemoveLast { ref key } if !key.is_empty() => {
                let key = key.clone();
                let wipe = match &sheet { Sheet::Remove { wipe, .. } => *wipe, _ => true };
                let name = self.setup_name(&key);
                let asked = key.clone();
                let work = move || client.unlink_computer(&asked, wipe);
                self.run_sheet(work, move |this, removal: ComputerRemoval, cx| {
                    this.sheet = None;
                    let (title, words, tone, again) = removal_words(&name, &removal);
                    // (One that didn't finish stays open, in the box's words: its button asks again.)
                    if again {
                        this.sheet = Some(sheet.clone());
                        this.sheet_problem = Some([title, words].into_iter().filter(|words| !words.is_empty()).collect::<Vec<_>>().join(": "));
                        cx.notify();
                        return;
                    }
                    this.removed = Some((title, words, tone));
                    this.read_setup(cx);
                    cx.emit(ComputersEvent::ReadAgain);
                    cx.emit(ComputersEvent::Select(None));
                    if removal.offer == Some(SetupOffer::ReinstallLocal) {
                        cx.emit(ComputersEvent::Reinstall);
                    }
                    this.rebuild(cx);
                }, cx);
            }
            _ => {}
        }
    }

    fn run_sheet<T: Send + 'static>(&mut self, work: impl FnOnce() -> kuvo_box::Result<T> + Send + 'static, ok: impl FnOnce(&mut ComputersView, T, &mut Context<ComputersView>) + 'static, cx: &mut Context<Self>) {
        self.sheet_problem = None;
        let then = move |this: &mut ComputersView, done: kuvo_box::Result<T>, cx: &mut Context<ComputersView>| {
            this.sheet_busy = None;
            match done {
                Ok(value) => ok(this, value, cx),
                Err(error) => {
                    this.sheet_problem = Some(said(&error));
                    cx.notify();
                }
            }
        };
        if !self.live {
            let done = work();
            return then(self, done, cx);
        }
        self.sheet_busy = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| then(this, done, cx)).ok();
        }));
        cx.notify();
    }

    /// The sheet open, over a dimmed page.
    pub(super) fn sheet_view(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let sheet = self.sheet.clone()?;
        if std::mem::take(&mut self.focus_sheet) {
            window.focus(&self.sheet_focus, cx);
        }
        let card = match &sheet {
            Sheet::Lead { picked } => self.lead_sheet(picked.clone(), cx),
            Sheet::Remove { key, wipe } => self.remove_sheet(key, *wipe, cx),
            Sheet::RemoveLast { key } => self.remove_last_sheet(key, cx),
            Sheet::RemoveKuvo { key, plan, choice, discard, stage } => self.remove_kuvo_sheet(key, plan.as_ref(), choice.as_deref(), *discard, stage, cx),
            Sheet::UnlinkAway { key } => self.unlink_away_sheet(key, cx),
        };
        let card = card
            .id("computers-sheet")
            .debug_selector(|| "computers-sheet".into())
            .track_focus(&self.sheet_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && this.sheet_busy.is_none() && !this.removing_now() {
                    this.close_sheet(cx);
                }
            }))
            .into_any_element();
        let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
            if this.sheet_busy.is_none() && !this.removing_now() {
                this.close_sheet(cx);
            }
        });
        Some(crate::settings::page::sheet(card, dismiss, cx))
    }

    fn sheet_frame(&self, width: f32, cx: &Context<Self>) -> gpui::Div {
        let theme = cx.theme();
        let c = &theme.colors;
        div().w(px(width)).max_w_full().rounded(radius::CARD).bg(c.elevated).border_1().border_color(c.border_strong).shadow(theme.elevated_shadow()).p(space::S5).flex().flex_col().gap(space::S4)
    }

    /// What the box refused in a sheet, in its words.
    fn sheet_problem_view(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let c = &cx.theme().colors;
        self.sheet_problem.clone().map(|problem| {
            div()
                .debug_selector(|| "sheet-problem".into())
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text)
                .child(div().pt(px(2.)).child(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning)))
                .child(div().flex_1().min_w_0().child(problem))
                .into_any_element()
        })
    }

    /// Cancel, and the sheet's button.
    fn sheet_foot(&self, label: String, danger: bool, ready: bool, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.sheet_busy.is_some();
        let go = Button::new("computers-sheet-go", label).disabled(!ready || busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.go(cx)));
        let go = if danger { go.destructive() } else { go.primary() };
        div()
            .pt(space::S1)
            .flex()
            .items_center()
            .justify_end()
            .gap(space::S2)
            .child(div().debug_selector(|| "computers-sheet-cancel".into()).child(Button::new("computers-sheet-cancel", "Cancel").disabled(busy).on_click(cx.listener(|this, _, _, cx| this.close_sheet(cx)))))
            .child(div().debug_selector(|| "computers-sheet-go".into()).child(go))
            .into_any_element()
    }

    fn radio(&self, selected: bool, danger: bool, cx: &Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        let fill = if danger { c.danger } else { c.accent };
        div()
            .size(px(16.))
            .flex_none()
            .rounded_full()
            .border_1()
            .border_color(if selected { fill } else { c.border_strong })
            .bg(if selected { fill } else { c.surface })
            .flex()
            .items_center()
            .justify_center()
            .when(selected, |d| d.child(div().size(px(6.)).rounded_full().bg(c.text_on_accent)))
            .into_any_element()
    }

    fn heading(title: String, words: String, cx: &Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().debug_selector(|| "sheet-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
            .when(!words.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(words)))
            .into_any_element()
    }

    /// Change Main Computer: your computers that can be, one picked.
    fn lead_sheet(&self, picked: Option<String>, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let main = self.led().and_then(|setup| setup.primary_key().map(str::to_owned)).map(|key| self.setup_name(&key)).unwrap_or_default();
        let candidates = self.candidates();
        let count = candidates.len();
        let rows = candidates.into_iter().enumerate().map(|(ix, candidate)| {
            let selected = picked.as_deref() == Some(candidate.key.as_str());
            let key = candidate.key.clone();
            let selector = format!("sheet-candidate-{}", candidate.key);
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .w_full()
                .flex()
                .items_center()
                .gap(space::S3)
                .px(space::S4)
                .py(space::S3)
                .cursor_pointer()
                .when(selected, |d| d.bg(c.accent.opacity(0.08)))
                .when(ix + 1 < count, |d| d.border_b_1().border_color(c.border))
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Sheet::Lead { picked, .. }) = &mut this.sheet {
                        *picked = Some(key.clone());
                        this.sheet_problem = None;
                        cx.notify();
                    }
                }))
                .child(self.radio(selected, false, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(space::S0_5)
                        .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(candidate.name.clone()))
                        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(candidate.detail)),
                )
        });
        let words = format!("Hand over device approvals, membership, and release coordination from {main} to another connected computer.");
        self.sheet_frame(500., cx)
            .child(Self::heading("Change main computer".into(), words, cx))
            .child(div().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).overflow_hidden().children(rows))
            .children(self.sheet_problem_view(cx))
            .child(self.sheet_foot("Hand Over Main Computer".into(), false, picked.is_some(), cx))
            .id("computers-sheet-card")
    }

    /// Remove another computer whose Kuvo doesn't describe its removal: unlink it, or unlink and
    /// wipe it (one that's away has its own sheet: it's unlinked, never wiped later).
    fn remove_sheet(&self, key: &str, wipe: bool, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let computer = self.listed(key);
        let name = computer.as_ref().map(|computer| computer.name.clone()).unwrap_or_default();
        let removals = self.removals(key).unwrap_or_default();
        let option = |id: &'static str, selected: bool, danger: bool, title: &'static str, body: String, wipe: bool, cx: &mut Context<Self>| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .w_full()
                .p(space::S3)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(if selected { if danger { c.danger } else { c.accent } } else { c.border })
                .bg(if selected { if danger { c.danger.opacity(0.06) } else { c.accent.opacity(0.06) } } else { c.card })
                .cursor_pointer()
                .flex()
                .items_start()
                .gap(space::S3)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(Sheet::Remove { wipe: picked, .. }) = &mut this.sheet {
                        *picked = wipe;
                        this.sheet_problem = None;
                        cx.notify();
                    }
                }))
                .child(div().pt(px(2.)).child(self.radio(selected, danger, cx)))
                .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S0_5).child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title)).child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(body)))
        };
        let wipe = (wipe && removals.wipes()) || !removals.unlinks();
        // (The main computer: the box says who takes its role first, in its own words.)
        let hand_over = removals.hand_over.clone().map(|words| {
            div()
                .debug_selector(|| "remove-hand-over".into())
                .px(space::S3)
                .py(space::S2)
                .rounded(radius::NAV)
                .bg(c.accent.opacity(0.08))
                .border_1()
                .border_color(c.accent.opacity(0.30))
                .flex()
                .items_start()
                .gap(space::S2)
                .child(div().pt(px(2.)).child(Icon::new(IconName::StarFilled).size(IconSize::Nav).color(c.accent)))
                .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(words))
        });
        // (Each as the box allows it.)
        let unlink = removals.unlinks().then(|| option("remove-unlink", !wipe, false, "Unlink", format!("{name} leaves your setup. Its sessions and bots stay on it as its own standalone setup."), false, cx));
        let wiping = removals.wipes().then(|| option("remove-wipe", wipe, true, "Unlink + wipe", format!("Removes {name} from your setup now, then erases Kuvo there."), true, cx));
        let label = if wipe { "Unlink & Wipe" } else { "Unlink" };
        self.sheet_frame(540., cx)
            .child(Self::heading(format!("Remove {name}"), String::new(), cx))
            .children(hand_over)
            .child(div().flex().flex_col().gap(space::S2).children(unlink).children(wiping))
            .children(self.sheet_problem_view(cx))
            .child(self.sheet_foot(label.into(), true, true, cx))
            .id("computers-sheet-card")
    }

    /// Remove the last computer: it's wiped, and your setup ends.
    fn remove_last_sheet(&self, key: &str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let name = self.setup_name(key);
        self.sheet_frame(520., cx)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(space::S3)
                    .child(div().size(px(36.)).flex_none().rounded(radius::NAV).bg(c.danger.opacity(0.12)).flex().items_center().justify_center().child(Icon::new(IconName::Warning).size(IconSize::Medium).color(c.danger)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(div().debug_selector(|| "sheet-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child("Remove your last computer?"))
                            .child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(format!("{name} is the only computer in your setup. Removing the last computer wipes Kuvo on this computer and ends your setup — Unlink alone isn’t available."))),
                    ),
            )
            .child(div().text_ui(TypeSize::Small).text_color(c.text_faint).child("After wiping, Kuvo will offer to reinstall cleanly on this computer."))
            .children(self.sheet_problem_view(cx))
            .child(self.sheet_foot("Wipe This Computer".into(), true, true, cx))
            .id("computers-sheet-card")
    }

    /// Whether Remove Kuvo is going now (its sheet stays until it's done).
    fn removing_now(&self) -> bool {
        matches!(&self.sheet, Some(Sheet::RemoveKuvo { stage: Stage::Removing(_), .. }))
    }

    /// A callout in the sheet: an icon, and what's said beside it in its tone's colour.
    fn callout(id: &'static str, icon: IconName, tone: gpui::Hsla, body: AnyElement, cx: &Context<Self>) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || id.into())
            .px(space::S3)
            .py(space::S2)
            .rounded(radius::NAV)
            .bg(tone.opacity(0.10))
            .border_1()
            .border_color(tone.opacity(0.35))
            .flex()
            .items_start()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(div().pt(px(2.)).child(Icon::new(icon).size(IconSize::Nav).color(tone)))
            .child(div().flex_1().min_w_0().child(body))
            .into_any_element()
    }

    /// Remove Kuvo from a computer (#5111): its box's words, two choices with neither picked, the
    /// uncommitted work All Data would delete (with the box to tick), and how it goes.
    fn remove_kuvo_sheet(&self, key: &str, plan: Option<&Result<RemovalSheet, String>>, choice: Option<&str>, discard: bool, stage: &Stage, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let name = self.setup_name(key);
        let frame = self.sheet_frame(560., cx);
        let plan = match plan {
            None => {
                return frame
                    .child(Self::heading(format!("Remove Kuvo from {name}"), String::new(), cx))
                    .child(div().debug_selector(|| "remove-kuvo-reading".into()).flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::spinner("remove-kuvo-spinner", IconSize::Nav, c.text_muted)).child(format!("Asking {name} what removing Kuvo does…")))
                    .child(self.sheet_foot(format!("Remove Kuvo from {name}"), true, false, cx))
                    .id("computers-sheet-card");
            }
            Some(Err(problem)) => {
                return frame
                    .child(Self::heading(format!("Remove Kuvo from {name}"), String::new(), cx))
                    .child(Self::callout("remove-kuvo-unread", IconName::Warning, c.warning, div().child(format!("{name} couldn’t say what removing Kuvo does: {problem}")).into_any_element(), cx))
                    .child(self.sheet_foot(format!("Remove Kuvo from {name}"), true, false, cx))
                    .id("computers-sheet-card");
            }
            Some(Ok(plan)) => plan,
        };
        match stage {
            Stage::Removing(started) => {
                return frame
                    .child(Self::heading(started.title.clone(), started.line.clone(), cx))
                    .child(div().debug_selector(|| "remove-kuvo-removing".into()).flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::spinner("remove-kuvo-spinner", IconSize::Nav, c.text_muted)).child("You can close this: Kuvo finishes removing itself on its own."))
                    .id("computers-sheet-card");
            }
            Stage::Done => {
                let words = plan.done(choice.unwrap_or("keep"));
                let here = self.listed(key).is_some_and(|computer| computer.here) && self.this_mac;
                let close = Button::new("computers-sheet-go", if here { "Quit Kuvo Code" } else { "Done" }).primary().on_click(cx.listener(move |this, _, _, cx| {
                    if here {
                        cx.quit();
                    } else {
                        this.close_sheet(cx);
                        cx.emit(ComputersEvent::Select(None));
                    }
                }));
                return frame
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(space::S3)
                            .child(div().size(px(36.)).flex_none().rounded(radius::NAV).bg(c.success.opacity(0.12)).flex().items_center().justify_center().child(Icon::new(IconName::Check).size(IconSize::Medium).color(c.success)))
                            .child(div().flex_1().min_w_0().child(Self::heading(words.title.clone(), words.line.clone(), cx))),
                    )
                    .child(div().pt(space::S1).flex().justify_end().child(div().debug_selector(|| "computers-sheet-go".into()).child(close)))
                    .id("computers-sheet-card");
            }
            Stage::Choosing => {}
        }
        let blocked = plan.why.clone();
        let main_moves = plan.main_moves.clone().map(|words| Self::callout("remove-kuvo-main", IconName::StarFilled, c.accent, div().child(words).into_any_element(), cx));
        let option = |each: &kuvo_box::areas::RemovalChoice, cx: &mut Context<Self>| {
            let selected = choice == Some(each.id.as_str());
            let danger = each.id == "all";
            let can = each.why.is_none() && blocked.is_none();
            let id = each.id.clone();
            let selector = format!("remove-kuvo-{}", each.id);
            let tint = if danger { c.danger } else { c.accent };
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .w_full()
                .p(space::S3)
                .rounded(radius::POPOVER)
                .border_1()
                .border_color(if selected { tint } else { c.border })
                .bg(if selected { tint.opacity(0.06) } else { c.card })
                .when(can, |d| d.cursor_pointer())
                .when(!can, |d| d.opacity(0.6))
                .flex()
                .items_start()
                .gap(space::S3)
                .when(can, |d| {
                    d.on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(Sheet::RemoveKuvo { choice, .. }) = &mut this.sheet {
                            *choice = Some(id.clone());
                            this.sheet_problem = None;
                            cx.notify();
                        }
                    }))
                })
                .child(div().pt(px(2.)).child(self.radio(selected, danger, cx)))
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
                                .gap(space::S2)
                                .child(div().flex_1().min_w_0().text_ui(TypeSize::Body).medium().text_color(c.text).child(each.title.clone()))
                                .children(each.size.clone().map(|size| div().debug_selector(|| "remove-kuvo-size".into()).flex_none().text_ui(TypeSize::Small).text_color(c.text_muted).child(size))),
                        )
                        .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child(each.line.clone()))
                        .children(each.why.clone().map(|why| div().text_ui(TypeSize::Small).text_color(c.warning).child(why))),
                )
        };
        let options: Vec<_> = plan.choices.iter().map(|each| option(each, cx)).collect();
        let all = choice == Some("all");
        let dirty = (!plan.uncommitted.is_empty()).then(|| {
            let here = self.listed(key).is_some_and(|computer| computer.here) && self.this_mac;
            let rows = plan.uncommitted.iter().enumerate().map(|(ix, tree)| {
                let path = tree.path.clone();
                let button = if here {
                    Button::new(SharedString::from(format!("remove-kuvo-open-{ix}")), "Open Folder").size(ButtonSize::Small).on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(&path)))
                } else {
                    Button::new(SharedString::from(format!("remove-kuvo-copy-{ix}")), "Copy Path").size(ButtonSize::Small).on_click(move |_, _, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(path.clone())))
                };
                div().flex().items_center().gap(space::S2).child(div().flex_1().min_w_0().truncate().child(tree.line.clone())).child(button)
            });
            let n = plan.uncommitted.len();
            let title = format!("Uncommitted work in {n} {}", if n == 1 { "worktree" } else { "worktrees" });
            let body = div()
                .flex()
                .flex_col()
                .gap(space::S1_5)
                .child(div().medium().child(title))
                .children(rows)
                .when(!all, |d| d.child(div().text_color(c.text_muted).child("Only Remove Kuvo & All Data deletes them.")))
                .when(all, |d| {
                    let words = plan.discard.clone().unwrap_or_default();
                    d.child(
                        div().pt(space::S1).debug_selector(|| "remove-kuvo-discard".into()).child(kuvo_ui::small::Checkbox::new("remove-kuvo-discard", discard).label(words).on_change({
                            let view = cx.entity().downgrade();
                            move |checked, _, cx| {
                                view.update(cx, |this, cx| {
                                    if let Some(Sheet::RemoveKuvo { discard, .. }) = &mut this.sheet {
                                        *discard = checked;
                                        cx.notify();
                                    }
                                })
                                .ok();
                            }
                        })),
                    )
                })
                .into_any_element();
            Self::callout("remove-kuvo-uncommitted", IconName::Warning, c.warning, body, cx)
        });
        let ready = ready_to_remove(plan, choice, discard);
        frame
            .child(Self::heading(plan.title.clone(), plan.line.clone(), cx))
            .children(main_moves)
            .children(blocked.map(|why| Self::callout("remove-kuvo-why", IconName::Warning, c.warning, div().child(why).into_any_element(), cx)))
            .child(div().flex().flex_col().gap(space::S2).children(options))
            .children(dirty)
            .children(self.sheet_problem_view(cx))
            .child(self.sheet_foot(plan.button.clone(), true, ready, cx))
            .id("computers-sheet-card")
    }

    /// A computer that's away: unlinked from your setup now, its trust revoked, its files left
    /// alone; it's never left a wipe to do later. In its lister's words (an older one gave none).
    fn unlink_away_sheet(&self, key: &str, cx: &mut Context<Self>) -> gpui::Stateful<gpui::Div> {
        let c = cx.theme().colors.clone();
        let name = self.setup_name(key);
        let words = self.removals(key).and_then(|removals| removals.away).unwrap_or_else(|| kuvo_box::areas::AwayRemoval {
            title: format!("Remove Kuvo from {name}"),
            line: format!("{name} is offline, so Kuvo can’t be removed from it now. It can leave your setup now: your computers stop trusting it at once, and its files stay as they are."),
            note: format!("Once {name} is back online, remove Kuvo from it here to delete its files."),
            button: format!("Unlink {name} Now"),
        });
        self.sheet_frame(560., cx)
            .child(Self::heading(words.title.clone(), String::new(), cx))
            .child(Self::callout("unlink-away-now", IconName::Info, c.text_muted, div().child(words.line.clone()).into_any_element(), cx))
            .child(div().debug_selector(|| "unlink-away-files".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(words.note.clone()))
            .children(self.sheet_problem_view(cx))
            .child(self.sheet_foot(words.button.clone(), true, true, cx))
            .id("computers-sheet-card")
    }

    // MARK: Drawing on the page

    /// A computer's page head: its tile, its name (or the field editing it), and its one line.
    pub(super) fn head(&mut self, computer: &Computer, line: String, urgent: bool, renaming: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let field = self.renaming.as_ref().filter(|_| renaming).map(|(_, field)| field.clone());
        let top: AnyElement = match field {
            Some(field) => {
                let busy = self.rename_busy.is_some();
                div()
                    .debug_selector(|| "rename-editor".into())
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().w(px(280.)).child(field))
                    .child(div().debug_selector(|| "rename-save".into()).child(Button::new("rename-save", "Save").primary().size(ButtonSize::Small).loading(busy).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.save_rename(cx)))))
                    .child(div().debug_selector(|| "rename-cancel".into()).child(Button::new("rename-cancel", "Cancel").size(ButtonSize::Small).disabled(busy).on_click(cx.listener(|this, _, _, cx| this.cancel_rename(cx)))))
                    .into_any_element()
            }
            None => div().debug_selector(|| "computer-head-name".into()).truncate().text_ui(TypeSize::Title).medium().text_color(c.text).child(computer.name.clone()).into_any_element(),
        };
        let under: AnyElement = if renaming {
            div()
                .debug_selector(|| "computer-head-line".into())
                .flex()
                .items_center()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text_muted)
                .child(Icon::new(IconName::Globe).size(IconSize::XSmall).color(c.text_faint))
                .child("Shown on every app in your setup")
                .into_any_element()
        } else if line.is_empty() {
            div().into_any_element()
        } else {
            // (A sandbox's last days in red, as its row says them.)
            div().debug_selector(|| "computer-head-line".into()).text_ui(TypeSize::Body).text_color(if urgent { c.danger } else { c.text_muted }).child(line).into_any_element()
        };
        div()
            .debug_selector(|| "computer-head".into())
            .pt(space::S8)
            .pb(space::S2)
            .flex()
            .items_center()
            .gap(space::S4)
            .child(tile(computer, px(56.), cx))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(if renaming { space::S1_5 } else { space::S1 }).child(top).child(under))
            .into_any_element()
    }
}

/// What tests and shots read and open.
impl ComputersView {
    /// The sheet open, if any: its title as drawn.
    pub fn sheet_open(&self) -> Option<&'static str> {
        self.sheet.as_ref().map(|sheet| match sheet {
            Sheet::Lead { .. } => "handover",
            Sheet::Remove { .. } => "remove",
            Sheet::RemoveLast { .. } => "remove-last",
            Sheet::RemoveKuvo { .. } => "remove-kuvo",
            Sheet::UnlinkAway { .. } => "unlink-away",
        })
    }

    /// What the box refused in the sheet open, in its words.
    pub fn sheet_refused(&self) -> Option<&str> {
        self.sheet_problem.as_deref()
    }

    /// The field editing a computer's name, where one is open.
    pub fn rename_field(&self) -> Option<Entity<TextField>> {
        self.renaming.as_ref().map(|(_, field)| field.clone())
    }

    /// Opens Remove… for `key` as its page's row does (shots).
    #[cfg(feature = "stand-in")]
    pub fn show_removal(&mut self, key: &str, wipe: bool, cx: &mut Context<Self>) {
        self.open_removal(key, cx);
        if let Some(Sheet::Remove { wipe: picked, .. }) = &mut self.sheet {
            *picked = wipe;
        }
        cx.notify();
    }

    /// Goes ahead with the removal sheet open, wiped or not, as its button does (shots).
    #[cfg(feature = "stand-in")]
    pub fn go_now(&mut self, wipe: bool, cx: &mut Context<Self>) {
        if let Some(Sheet::Remove { wipe: picked, .. }) = &mut self.sheet {
            *picked = wipe;
        }
        self.go(cx);
    }

    /// Picks a choice in Remove Kuvo's sheet, and ticks its box, as clicks do (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn pick_removal(&mut self, picked: &str, discard: bool, cx: &mut Context<Self>) {
        if let Some(Sheet::RemoveKuvo { choice, discard: ticked, .. }) = &mut self.sheet {
            *choice = Some(picked.to_owned());
            *ticked = discard;
        }
        cx.notify();
    }

    /// Goes ahead with the sheet open, as its button does (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn press_sheet(&mut self, cx: &mut Context<Self>) {
        self.go(cx);
    }

    /// Remove Kuvo's sheet as it ends: the computer stopped answering (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn removal_finished(&mut self, cx: &mut Context<Self>) {
        if let Some(Sheet::RemoveKuvo { stage, .. }) = &mut self.sheet {
            *stage = Stage::Done;
        }
        cx.notify();
    }

    /// Whether the sheet's button can be pressed now (tests).
    pub fn sheet_ready(&self) -> Option<bool> {
        let Some(Sheet::RemoveKuvo { plan: Some(Ok(plan)), choice, discard, stage: Stage::Choosing, .. }) = &self.sheet else { return None };
        Some(ready_to_remove(plan, choice.as_deref(), *discard))
    }

    /// Opens Change Main Computer as its button does (shots).
    #[cfg(feature = "stand-in")]
    pub fn show_lead(&mut self, picked: Option<&str>, cx: &mut Context<Self>) {
        self.open_lead(Sheet::Lead { picked: picked.map(str::to_owned) }, cx);
    }

    /// Opens Details on the page shown, as its row does (shots).
    #[cfg(feature = "stand-in")]
    pub fn open_details(&mut self, cx: &mut Context<Self>) {
        self.details = true;
        self.rebuild(cx);
    }

    /// Starts renaming `key` as its row does (shots).
    #[cfg(feature = "stand-in")]
    pub fn show_rename(&mut self, key: &str, cx: &mut Context<Self>) {
        self.start_rename(key, cx);
    }

}

