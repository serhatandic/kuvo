//! Removing Kuvo from a computer (#5111), as its own box describes it: its words, two choices with
//! keeping picked first, the uncommitted work deleting everything would delete, and how it goes. A sheet over a
//! computer's page in Computers and Settings; and on Windows the window Installed apps opens to
//! uninstall Kuvo (`crate::uninstall`). Everything decided here is the box's: this draws it.

use std::sync::Arc;

use gpui::{AnyElement, App, Context, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Task, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::BoxClient;
use kuvo_box::accounts::said;
use kuvo_box::areas::{RemovalSheet, RemovalStarted};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    theme::{radius, space},
};

/// How tall its own window gets.
const TALLEST: gpui::Pixels = px(720.);

/// Who says what removing Kuvo does, and does it: a computer's box, answering in its own words.
pub trait Removes: Send + Sync {
    fn sheet(&self) -> Result<RemovalSheet, String>;
    /// Starts it (`state` is `removing`), or where it's waited for, does it whole (`removed`).
    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String>;
    /// How one that was started stands: its sheet, until it stops answering.
    fn standing(&self) -> Result<RemovalSheet, String> {
        self.sheet()
    }
    /// How it ended once it stopped answering, where that can be told from here.
    fn ended(&self, _choice: &str) -> Result<Ended, String> {
        Ok(Ended::Quiet)
    }
}

/// How a removal ended.
#[derive(Clone, Debug, PartialEq)]
pub enum Ended {
    /// It stopped answering, which is all that's known.
    Quiet,
    /// All of it was seen to go, a Mac's app to the Trash.
    Whole,
    /// Something stays that should have gone: what's said of it.
    Left(String),
}

impl Removes for BoxClient {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        self.removal_sheet().map_err(|error| said(&error))
    }

    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String> {
        self.remove_kuvo(choice, discard).map_err(|error| said(&error))
    }
}

/// This Mac's Kuvo, asked from its app: the app goes to the Trash as the last step, once its box has
/// stopped, and the program it carries says how that ended.
#[cfg(target_os = "macos")]
struct InTheApp {
    client: BoxClient,
    program: std::path::PathBuf,
}

#[cfg(target_os = "macos")]
impl Removes for InTheApp {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        self.client.sheet()
    }

    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String> {
        Removes::remove(&self.client, choice, discard)
    }

    fn ended(&self, choice: &str) -> Result<Ended, String> {
        let asked = std::process::Command::new(&self.program).args(["removal-ended", choice]).stdin(std::process::Stdio::null()).output();
        let said: Option<serde_json::Value> = asked.ok().and_then(|said| serde_json::from_slice(&said.stdout).ok());
        match said {
            Some(said) if said["result"] == "failed" => Err(said["message"].as_str().unwrap_or("It couldn’t be done.").to_owned()),
            Some(said) => Ok(said["line"].as_str().map_or(Ended::Whole, |line| Ended::Left(line.to_owned()))),
            // (It went to the Trash with the app: all the rest was done before.)
            None if !self.program.exists() => Ok(Ended::Whole),
            None => Err("Kuvo stopped here, but it couldn’t be checked whether all of it was removed.".into()),
        }
    }
}

/// Who removes this Mac's Kuvo from its own app.
#[cfg(target_os = "macos")]
pub fn in_the_app(client: BoxClient) -> Arc<dyn Removes> {
    let carried = std::env::current_exe().ok().and_then(|program| kuvo_box::install::carried(&program));
    match carried.map(|carried| carried.release.join("kuvo-install-bin")).filter(|program| program.is_file()) {
        Some(program) => Arc::new(InTheApp { client, program }),
        None => Arc::new(client),
    }
}

/// How it stands, once asked.
#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Choosing,
    /// The box took it, in its words; it's going.
    Removing(RemovalStarted),
    /// The computer stopped answering: it's done.
    Done,
}

pub enum RemoveKuvoEvent {
    /// Cancel.
    Closed,
    /// It's done, and said so.
    Removed,
    /// What's said of it was read.
    Finished,
}

/// How a removal that was started came out, asked of `standing` now and then: done once the box
/// said it was removing and then stopped answering, twice running (it left your setup, and Kuvo
/// stopped there). Anything else ends with its words.
#[derive(Default)]
pub struct Follow {
    seen: bool,
    quiet: u32,
    asked: u32,
}

impl Follow {
    pub const EVERY: std::time::Duration = std::time::Duration::from_millis(1500);

    /// What `standing` just said; none while it's still going.
    pub fn heard(&mut self, standing: Result<RemovalSheet, String>) -> Option<Result<(), String>> {
        self.asked += 1;
        match standing {
            Ok(plan) if plan.problem.is_some() => return Some(Err(plan.problem.unwrap_or_default())),
            Ok(plan) if plan.state.as_deref() == Some("removing") => {
                self.seen = true;
                self.quiet = 0;
            }
            Ok(_) => return Some(Err("It stopped removing Kuvo without saying why. Choose again to go on with it.".into())),
            Err(_) if self.seen => {
                self.quiet += 1;
                if self.quiet >= 2 {
                    return Some(Ok(()));
                }
            }
            Err(error) => return Some(Err(format!("It stopped answering before it said the removal had begun: {error}"))),
        }
        // (Ten minutes at most: leaving the setup and a backup take a while, not longer.)
        (self.asked > 400).then(|| Err("It hasn’t finished in ten minutes. Look again later.".into()))
    }
}

pub struct RemoveKuvo {
    /// None where this app doesn't reach the computer.
    asks: Option<Arc<dyn Removes>>,
    /// The computer's name, until its box gives it.
    name: String,
    /// It's the computer this app runs on.
    here: bool,
    /// Asked off this thread; else at once (tests and shots).
    live: bool,
    /// In a window of its own, not over a page.
    window: bool,
    /// What the box says it does; none while it's read.
    plan: Option<Result<RemovalSheet, String>>,
    choice: Option<String>,
    /// The box ticked to delete uncommitted work, where All Data would.
    discard: bool,
    stage: Stage,
    busy: Option<Task<()>>,
    problem: Option<String>,
    /// How it ended, once it's done.
    ended: Ended,
    focus: FocusHandle,
}

impl EventEmitter<RemoveKuvoEvent> for RemoveKuvo {}

impl Focusable for RemoveKuvo {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl RemoveKuvo {
    pub fn new(asks: Option<Arc<dyn Removes>>, name: String, here: bool, live: bool, cx: &mut Context<Self>) -> RemoveKuvo {
        RemoveKuvo { asks, name, here, live, window: false, plan: None, choice: None, discard: false, stage: Stage::Choosing, busy: None, problem: None, ended: Ended::Quiet, focus: cx.focus_handle() }
    }

    /// The same as a window's whole content.
    pub fn in_a_window(mut self) -> RemoveKuvo {
        self.window = true;
        self
    }

    /// Whether it's asking, or removing.
    pub fn at_work(&self) -> bool {
        self.busy.is_some() || matches!(self.stage, Stage::Removing(_))
    }

    /// Reads what removing Kuvo does, from the computer's own box.
    pub fn read(&mut self, cx: &mut Context<Self>) {
        let Some(asks) = self.asks.clone() else {
            self.plan = Some(Err("This app doesn’t reach it now.".into()));
            return cx.notify();
        };
        self.run(move || asks.sheet(), |this, plan, cx| this.read_plan(plan, cx), cx);
    }

    fn read_plan(&mut self, plan: Result<RemovalSheet, String>, cx: &mut Context<Self>) {
        if let Ok(plan) = &plan {
            self.name.clone_from(&plan.computer);
            // (One that stopped before says why, with the choices to go on.)
            self.problem.clone_from(&plan.problem);
            // What can be undone is picked first: Kuvo's data there stays. (One thing to do isn't a choice.)
            self.choice = match plan.choices.as_slice() {
                [only] => Some(only.id.clone()),
                _ => plan.choice("keep").filter(|keep| keep.why.is_none()).map(|keep| keep.id.clone()),
            };
        }
        self.plan = Some(plan);
        cx.notify();
    }

    fn run<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            work,
            move |this, done, cx| {
                this.busy = None;
                then(this, done, cx);
                cx.notify();
            },
        );
        started.keep(&mut self.busy);
        if live {
            cx.notify();
        }
    }

    /// Whether the button can be pressed; none where there's nothing to choose.
    pub fn ready(&self) -> Option<bool> {
        match (&self.plan, &self.stage) {
            (Some(Ok(plan)), Stage::Choosing) => Some(ready_to_remove(plan, self.choice.as_deref(), self.discard)),
            _ => None,
        }
    }

    /// What was refused, in the box's words.
    pub fn refused(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Goes ahead with what's chosen, as its button does.
    pub fn go(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        if self.stage == Stage::Done {
            return cx.emit(RemoveKuvoEvent::Finished);
        }
        let (Some(true), Some(Ok(plan)), Some(choice), Some(asks)) = (self.ready(), &self.plan, self.choice.clone(), self.asks.clone()) else { return };
        let count = (choice == "all" && !plan.uncommitted.is_empty()).then_some(plan.uncommitted.len());
        self.problem = None;
        let work = move || asks.remove(&choice, count);
        self.run(work, |this, started, cx| match started {
            Err(problem) => {
                this.problem = Some(problem);
                cx.notify();
            }
            Ok(started) if started.state == "removed" => this.finished(Ended::Quiet, cx),
            Ok(started) => {
                this.stage = Stage::Removing(started);
                if this.live {
                    this.follow(cx);
                }
                cx.notify();
            }
        }, cx);
    }

    /// Asks again, while the removal goes, until it's done or says it stopped (its words, and the
    /// choices again).
    fn follow(&mut self, cx: &mut Context<Self>) {
        let (Some(asks), Some(choice)) = (self.asks.clone(), self.choice.clone()) else { return };
        self.busy = Some(cx.spawn(async move |this, cx| {
            let mut follow = Follow::default();
            let outcome = loop {
                cx.background_executor().timer(Follow::EVERY).await;
                let asks = asks.clone();
                let standing = cx.background_executor().spawn(async move { asks.standing() }).await;
                if let Some(outcome) = follow.heard(standing) {
                    break outcome;
                }
            };
            let outcome = match outcome {
                Ok(()) => cx.background_executor().spawn(async move { asks.ended(&choice) }).await,
                Err(stopped) => Err(stopped),
            };
            this.update(cx, |this, cx| {
                this.busy = None;
                match outcome {
                    Ok(ended) => this.finished(ended, cx),
                    Err(problem) => {
                        this.stage = Stage::Choosing;
                        this.problem = Some(problem);
                    }
                }
                cx.notify();
            })
            .ok();
        }));
    }

    /// It's done: the computer stopped answering, and nothing says it didn't end well.
    pub fn finished(&mut self, ended: Ended, cx: &mut Context<Self>) {
        self.ended = ended;
        self.stage = Stage::Done;
        cx.emit(RemoveKuvoEvent::Removed);
        cx.notify();
    }

    /// Picks a choice, and ticks its box, as clicks do (tests and shots).
    pub fn pick(&mut self, choice: &str, discard: bool, cx: &mut Context<Self>) {
        self.choice = Some(choice.to_owned());
        self.discard = discard;
        cx.notify();
    }

    /// Cancel, and the button.
    fn foot(&self, label: String, ready: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let busy = self.busy.is_some();
        // (Reading what it does can be given up on; doing it can't.)
        let stays = busy && self.plan.is_some();
        vec![
            div().debug_selector(|| "computers-sheet-cancel".into()).child(Button::new("computers-sheet-cancel", "Cancel").disabled(stays).on_click(cx.listener(|_, _, _, cx| cx.emit(RemoveKuvoEvent::Closed)))).into_any_element(),
            div().debug_selector(|| "computers-sheet-go".into()).child(Button::new("computers-sheet-go", label).destructive().disabled(!ready || busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.go(cx)))).into_any_element(),
        ]
    }

    /// Remove Kuvo from a computer (#5111): its box's words, two choices with keeping picked first, the
    /// uncommitted work deleting everything would delete (with the box to tick), and how it goes.
    fn card(&self, cx: &mut Context<Self>) -> Card {
        let c = cx.theme().colors.clone();
        let name = &self.name;
        let (choice, discard, here) = (self.choice.as_deref(), self.discard, self.here);
        // (Until its own words are here.)
        let asked = if here { format!("Remove Kuvo from {}?", crate::launch::HERE_IN_WORDS) } else { format!("Remove {name}?") };
        let plan = match &self.plan {
            None => {
                return Card::new(asked.clone(), String::new())
                    .child(kuvo_ui::LoadingLabel::new("remove-kuvo-reading", format!("Asking {name} what removing Kuvo does…")).compact())
                    .foot(self.foot("Remove".into(), false, cx));
            }
            Some(Err(problem)) => {
                return Card::new(asked.clone(), String::new())
                    .child(
                        kuvo_ui::CouldntLoad::new("remove-kuvo-unread", format!("{name} couldn’t say what removing Kuvo does."))
                            .icon(IconName::Warning)
                            .then(problem.clone())
                            .on_retry(cx.listener(|this, _, _, cx| {
                                this.plan = None;
                                this.read(cx);
                            })),
                    )
                    .foot(self.foot("Remove".into(), false, cx));
            }
            Some(Ok(plan)) => plan,
        };
        match &self.stage {
            Stage::Removing(started) => {
                return Card::new(started.title.clone(), started.line.clone())
                    .child(div().debug_selector(|| "remove-kuvo-removing".into()).flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::spinner("remove-kuvo-spinner", IconSize::Nav, c.text_muted)).child("You can close this: Kuvo finishes removing itself on its own."));
            }
            Stage::Done => {
                let words = plan.done(choice.unwrap_or("keep"));
                let line = match (&self.ended, &plan.trash) {
                    (Ended::Left(line), _) => line.clone(),
                    (Ended::Whole, Some(trash)) => if choice == Some("all") { trash.all.clone() } else { trash.keep.clone() },
                    _ => words.line.clone(),
                };
                let close = Button::new("computers-sheet-go", if here && !self.window { "Quit Kuvo" } else { "Done" }).primary().on_click(cx.listener(move |_, _, _, cx| {
                    if here {
                        cx.quit();
                    } else {
                        cx.emit(RemoveKuvoEvent::Finished);
                    }
                }));
                let mut card = Card::new(words.title.clone(), line).foot(vec![div().debug_selector(|| "computers-sheet-go".into()).child(close).into_any_element()]);
                card.tile = Some(if matches!(self.ended, Ended::Left(_)) { sheet_parts::tile(IconName::Warning, c.warning) } else { sheet_parts::tile(IconName::Check, c.success) });
                return card;
            }
            Stage::Choosing => {}
        }
        let blocked = plan.why.clone();
        let main_moves = plan.main_moves.clone().map(|words| kuvo_ui::Notice::inline("remove-kuvo-main", kuvo_ui::Tone::Info, words).icon(IconName::StarFilled).callout());
        let option = |each: &kuvo_box::areas::RemovalChoice, cx: &mut Context<Self>| {
            let selected = choice == Some(each.id.as_str());
            let danger = each.id == "all";
            let can = each.why.is_none() && blocked.is_none();
            let id = each.id.clone();
            let card = kuvo_ui::OptionCard::new(format!("remove-kuvo-{}", each.id), each.title.clone())
                .description(each.line.clone())
                .selected(selected)
                .danger(danger)
                .disabled(!can)
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.choice = Some(id.clone());
                    this.problem = None;
                    cx.notify();
                }));
            let card = match each.size.clone() {
                Some(size) => card.title_end(div().debug_selector(|| "remove-kuvo-size".into()).child(size)),
                None => card,
            };
            match each.why.clone() {
                Some(why) => card.below(div().text_ui(TypeSize::Small).text_color(c.warning_text).child(why)),
                None => card,
            }
        };
        let options: Vec<_> = plan.choices.iter().map(|each| option(each, cx)).collect();
        let all = choice == Some("all");
        let dirty = (!plan.uncommitted.is_empty()).then(|| {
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
                .text_ui(TypeSize::Small)
                .text_color(c.text)
                .children(rows)
                .when(!all, |d| d.child(div().text_color(c.text_muted).child("They stay as they are unless you delete everything.")))
                .when(all, |d| {
                    let words = plan.discard.clone().unwrap_or_default();
                    d.child(
                        div().pt(space::S1).debug_selector(|| "remove-kuvo-discard".into()).child(kuvo_ui::small::Checkbox::new("remove-kuvo-discard", discard).label(words).on_change({
                            let view = cx.entity().downgrade();
                            move |checked, _, cx| {
                                view.update(cx, |this, cx| {
                                    this.discard = checked;
                                    cx.notify();
                                })
                                .ok();
                            }
                        })),
                    )
                })
;
            kuvo_ui::Notice::inline("remove-kuvo-uncommitted", kuvo_ui::Tone::Warning, title).below(body).callout()
        });
        let ready = ready_to_remove(plan, choice, discard);
        Card::new(plan.title.clone(), plan.line.clone())
            .children(main_moves)
            .children(blocked.map(|why| kuvo_ui::Notice::inline("remove-kuvo-why", kuvo_ui::Tone::Warning, why).callout()))
            .child(div().flex().flex_col().gap(space::S2).children(options))
            .children(dirty)
            .children(sheet_parts::problem(self.problem.as_deref(), cx))
            .foot(self.foot(plan.button.clone(), ready, cx))
    }
}

/// What a stage of it shows: its heading (and a tile beside it, once it's done), what it holds and
/// its buttons. Over Computers it's a dialog; in a window of its own, the window is its frame.
struct Card {
    title: String,
    line: String,
    tile: Option<AnyElement>,
    body: Vec<AnyElement>,
    foot: Vec<AnyElement>,
}

impl Card {
    fn new(title: String, line: String) -> Self {
        Self { title, line, tile: None, body: Vec::new(), foot: Vec::new() }
    }

    fn child(mut self, child: impl IntoElement) -> Self {
        self.body.push(child.into_any_element());
        self
    }

    fn children(mut self, children: impl IntoIterator<Item = impl IntoElement>) -> Self {
        self.body.extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }

    fn foot(mut self, buttons: Vec<AnyElement>) -> Self {
        self.foot = buttons;
        self
    }
}

impl Render for RemoveKuvo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = self.card(cx);
        if !self.window {
            let mut modal = sheet_parts::frame(560., card.title).title_selector("sheet-title").description(card.line).children(card.body);
            if let Some(tile) = card.tile {
                modal = modal.head(tile);
            }
            for button in card.foot {
                modal = modal.button(button);
            }
            return modal.into_any_element();
        }
        // (Its own window is its frame: the heading, what it holds, and its buttons at the foot.)
        let heading = sheet_parts::heading(card.title, card.line, cx);
        let heading = match card.tile {
            Some(tile) => div().flex().items_start().gap(space::S3).child(tile).child(div().flex_1().min_w_0().child(heading)).into_any_element(),
            None => heading,
        };
        let card = div()
            .w_full()
            .min_h_full()
            .p(space::S5)
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(heading)
            .children(card.body)
            .child(div().mt_auto().pt(space::S1).flex().items_center().justify_end().gap(space::S2).children(card.foot));
        // (What was refused, or uncommitted work, makes it longer: its window grows to show it all, and
        // scrolls where the screen is too small for that.)
        let card = card.on_children_prepainted(|children, window, cx| {
            let gaps = space::S4 * children.len().saturating_sub(1) as f32;
            let needed = children.iter().fold(space::S5 * 2. + gaps, |all, child| all + child.size.height);
            let now = window.viewport_size();
            if needed > now.height + px(1.) && now.height < TALLEST {
                window.defer(cx, move |window, _| window.resize(gpui::size(now.width, needed.min(TALLEST))));
            }
        });
        let c = &cx.theme().colors;
        div()
            .id("remove-kuvo-window")
            .size_full()
            .bg(c.surface)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && !this.at_work() {
                    cx.emit(RemoveKuvoEvent::Closed);
                }
            }))
            .overflow_y_scroll()
            .child(card)
            .into_any_element()
    }
}

/// Remove Kuvo's button goes only with a choice picked that can be done, and, where All Data
/// would delete uncommitted work, its box ticked.
fn ready_to_remove(plan: &RemovalSheet, choice: Option<&str>, discard: bool) -> bool {
    plan.why.is_none()
        && choice.is_some_and(|choice| plan.choice(choice).is_some_and(|each| each.why.is_none()))
        && (choice != Some("all") || plan.uncommitted.is_empty() || discard)
}

/// What a sheet's drawn of, for every sheet over Computers.
pub mod sheet_parts {
    use super::*;

    /// A sheet over Computers: a dialog this wide, found by tests as `computers-sheet-card`. Its
    /// title is found as `sheet-title`.
    pub fn frame(width: f32, title: impl Into<SharedString>) -> kuvo_ui::Modal {
        kuvo_ui::Modal::new("computers-sheet-card", title).w(px(width))
    }

    /// The tile beside a sheet's title where it tells how something ended (done, or the last).
    pub fn tile(icon: IconName, tone: gpui::Hsla) -> AnyElement {
        div().size(px(36.)).flex_none().rounded(radius::NAV).bg(tone.opacity(0.12)).flex().items_center().justify_center().child(Icon::new(icon).size(IconSize::Medium).color(tone)).into_any_element()
    }

    /// What the box refused, in its words.
    pub fn problem(problem: Option<&str>, _cx: &App) -> Option<AnyElement> {
        problem.map(|problem| kuvo_ui::Notice::said("sheet-problem", kuvo_ui::Tone::Warning, problem.to_owned()).into_any_element())
    }

    pub fn heading(title: String, words: String, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().debug_selector(|| "sheet-title".into()).text_ui(TypeSize::Title).medium().text_color(c.text).child(title))
            .when(!words.is_empty(), |d| d.child(div().text_ui(TypeSize::Body).text_color(c.text_muted).child(words)))
            .into_any_element()
    }
}
