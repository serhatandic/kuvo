//! Removing Kuvo from a computer (#5111), as its own box describes it: its words, two choices with
//! neither picked, the uncommitted work All Data would delete, and how it goes. A sheet over a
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
    fn ended(&self, _choice: &str) -> Result<(), String> {
        Ok(())
    }
}

impl Removes for BoxClient {
    fn sheet(&self) -> Result<RemovalSheet, String> {
        self.removal_sheet().map_err(|error| said(&error))
    }

    fn remove(&self, choice: &str, discard: Option<usize>) -> Result<RemovalStarted, String> {
        self.remove_kuvo(choice, discard).map_err(|error| said(&error))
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
        RemoveKuvo { asks, name, here, live, window: false, plan: None, choice: None, discard: false, stage: Stage::Choosing, busy: None, problem: None, focus: cx.focus_handle() }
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
            // (One thing to do isn't a choice.)
            if let [only] = plan.choices.as_slice() {
                self.choice = Some(only.id.clone());
            }
        }
        self.plan = Some(plan);
        cx.notify();
    }

    fn run<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        if !self.live {
            let done = work();
            return then(self, done, cx);
        }
        self.busy = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                this.busy = None;
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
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
            Ok(started) if started.state == "removed" => this.finished(cx),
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
                stopped => stopped,
            };
            this.update(cx, |this, cx| {
                this.busy = None;
                match outcome {
                    Ok(()) => this.finished(cx),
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
    pub fn finished(&mut self, cx: &mut Context<Self>) {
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
    fn foot(&self, label: String, ready: bool, cx: &mut Context<Self>) -> AnyElement {
        let busy = self.busy.is_some();
        // (Reading what it does can be given up on; doing it can't.)
        let stays = busy && self.plan.is_some();
        div()
            .when(self.window, |foot| foot.mt_auto())
            .pt(space::S1)
            .flex()
            .items_center()
            .justify_end()
            .gap(space::S2)
            .child(div().debug_selector(|| "computers-sheet-cancel".into()).child(Button::new("computers-sheet-cancel", "Cancel").disabled(stays).on_click(cx.listener(|_, _, _, cx| cx.emit(RemoveKuvoEvent::Closed)))))
            .child(div().debug_selector(|| "computers-sheet-go".into()).child(Button::new("computers-sheet-go", label).destructive().disabled(!ready || busy).loading(busy).on_click(cx.listener(|this, _, _, cx| this.go(cx)))))
            .into_any_element()
    }

    /// Remove Kuvo from a computer (#5111): its box's words, two choices with neither picked, the
    /// uncommitted work All Data would delete (with the box to tick), and how it goes.
    fn card(&self, cx: &mut Context<Self>) -> gpui::Div {
        let c = cx.theme().colors.clone();
        let name = &self.name;
        let frame = if self.window { div().w_full().min_h_full().p(space::S5).flex().flex_col().gap(space::S4) } else { sheet_parts::frame(560., cx) };
        let (choice, discard, here) = (self.choice.as_deref(), self.discard, self.here);
        let plan = match &self.plan {
            None => {
                return frame
                    .child(sheet_parts::heading(format!("Remove Kuvo from {name}"), String::new(), cx))
                    .child(kuvo_ui::LoadingLabel::new("remove-kuvo-reading", format!("Asking {name} what removing Kuvo does…")).compact())
                    .child(self.foot(format!("Remove Kuvo from {name}"), false, cx));
            }
            Some(Err(problem)) => {
                return frame
                    .child(sheet_parts::heading(format!("Remove Kuvo from {name}"), String::new(), cx))
                    .child(
                        kuvo_ui::CouldntLoad::new("remove-kuvo-unread", format!("{name} couldn’t say what removing Kuvo does."))
                            .icon(IconName::Warning)
                            .then(problem.clone())
                            .on_retry(cx.listener(|this, _, _, cx| {
                                this.plan = None;
                                this.read(cx);
                            })),
                    )
                    .child(self.foot(format!("Remove Kuvo from {name}"), false, cx));
            }
            Some(Ok(plan)) => plan,
        };
        match &self.stage {
            Stage::Removing(started) => {
                return frame
                    .child(sheet_parts::heading(started.title.clone(), started.line.clone(), cx))
                    .child(div().debug_selector(|| "remove-kuvo-removing".into()).flex().items_center().gap(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::spinner("remove-kuvo-spinner", IconSize::Nav, c.text_muted)).child("You can close this: Kuvo finishes removing itself on its own."));
            }
            Stage::Done => {
                let words = plan.done(choice.unwrap_or("keep"));
                let close = Button::new("computers-sheet-go", if here && !self.window { "Quit Kuvo Code" } else { "Done" }).primary().on_click(cx.listener(move |_, _, _, cx| {
                    if here {
                        cx.quit();
                    } else {
                        cx.emit(RemoveKuvoEvent::Finished);
                    }
                }));
                return frame
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap(space::S3)
                            .child(div().size(px(36.)).flex_none().rounded(radius::NAV).bg(c.success.opacity(0.12)).flex().items_center().justify_center().child(Icon::new(IconName::Check).size(IconSize::Medium).color(c.success)))
                            .child(div().flex_1().min_w_0().child(sheet_parts::heading(words.title.clone(), words.line.clone(), cx))),
                    )
                    .child(div().when(self.window, |foot| foot.mt_auto()).pt(space::S1).flex().justify_end().child(div().debug_selector(|| "computers-sheet-go".into()).child(close)));
            }
            Stage::Choosing => {}
        }
        let blocked = plan.why.clone();
        let main_moves = plan.main_moves.clone().map(|words| sheet_parts::callout("remove-kuvo-main", IconName::StarFilled, c.accent, div().child(words).into_any_element(), cx));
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
                        this.choice = Some(id.clone());
                        this.problem = None;
                        cx.notify();
                    }))
                })
                .child(div().pt(px(2.)).child(sheet_parts::radio(selected, danger, cx)))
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
                                    this.discard = checked;
                                    cx.notify();
                                })
                                .ok();
                            }
                        })),
                    )
                })
                .into_any_element();
            sheet_parts::callout("remove-kuvo-uncommitted", IconName::Warning, c.warning, body, cx)
        });
        let ready = ready_to_remove(plan, choice, discard);
        frame
            .child(sheet_parts::heading(plan.title.clone(), plan.line.clone(), cx))
            .children(main_moves)
            .children(blocked.map(|why| sheet_parts::callout("remove-kuvo-why", IconName::Warning, c.warning, div().child(why).into_any_element(), cx)))
            .child(div().flex().flex_col().gap(space::S2).children(options))
            .children(dirty)
            .children(sheet_parts::problem(self.problem.as_deref(), cx))
            .child(self.foot(plan.button.clone(), ready, cx))
    }
}

impl Render for RemoveKuvo {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let card = self.card(cx);
        if !self.window {
            return card.into_any_element();
        }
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

    pub fn frame(width: f32, cx: &App) -> gpui::Div {
        let theme = cx.theme();
        let c = &theme.colors;
        div().w(px(width)).max_w_full().rounded(radius::CARD).bg(c.elevated).border_1().border_color(c.border_strong).shadow(theme.elevated_shadow()).p(space::S5).flex().flex_col().gap(space::S4)
    }

    /// What the box refused, in its words.
    pub fn problem(problem: Option<&str>, cx: &App) -> Option<AnyElement> {
        let c = &cx.theme().colors;
        problem.map(|problem| {
            div()
                .debug_selector(|| "sheet-problem".into())
                .flex()
                .items_start()
                .gap(space::S2)
                .text_ui(TypeSize::Small)
                .text_color(c.text)
                .child(div().pt(px(2.)).child(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning)))
                .child(div().flex_1().min_w_0().child(problem.to_owned()))
                .into_any_element()
        })
    }

    pub fn radio(selected: bool, danger: bool, cx: &App) -> AnyElement {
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

    /// A callout: an icon, and what's said beside it in its tone's colour.
    pub fn callout(id: &'static str, icon: IconName, tone: gpui::Hsla, body: AnyElement, cx: &App) -> AnyElement {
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
}
