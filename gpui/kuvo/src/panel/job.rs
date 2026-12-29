//! One change of a bot's job in the side panel: the whole job, with what it changed marked in its
//! words, however the job stands now. (The job as it is now is on the bot's own page.)

use gpui::{App, Context, Entity, HighlightStyle, InteractiveElement, IntoElement, ParentElement, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement, StrikethroughStyle, Styled, StyledText, Subscription, WeakEntity, Window, div, prelude::FluentBuilder as _, px};
use kuvo_box::asks::{Mark, MarkedLine};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, IconName, StyledType, TypeSize, theme::space};

use crate::{areas::{AreaView, Reading}, conversation::{ConversationView, JobChange}};

pub struct JobView {
    change: JobChange,
    conversation: WeakEntity<ConversationView>,
    bots: Option<Entity<AreaView>>,
    /// The bot's job now, where the bots here say it: only for whether it was changed again.
    job: Option<String>,
    /// Which of its changes it's at.
    at: usize,
    scroll: ScrollHandle,
    /// Its bar has no room for the time beside how the change stands.
    tight: bool,
    _watches: Vec<Subscription>,
}

/// What "12 changes, 20:08 · Changed again since" takes: with less, the time goes.
const ROOM: Pixels = px(256.);

/// How the change stands now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stands {
    /// Nothing is known to have changed it since.
    Current,
    Undone,
    /// The job was changed again since.
    Past,
}

impl JobView {
    #[cfg(feature = "stand-in")]
    pub fn scroll(&self) -> &ScrollHandle {
        &self.scroll
    }

    pub fn new(change: JobChange, conversation: WeakEntity<ConversationView>, bots: Option<Entity<AreaView>>, cx: &mut Context<Self>) -> JobView {
        let mut watches: Vec<Subscription> = bots.iter().map(|bots| cx.observe(bots, |this: &mut JobView, _, cx| this.read(cx))).collect();
        watches.extend(conversation.upgrade().map(|conversation| cx.observe(&conversation, |this: &mut JobView, _, cx| this.read(cx))));
        let mut view = JobView { change, conversation, bots, job: None, at: 0, scroll: ScrollHandle::new(), tight: false, _watches: watches };
        view.job = view.job_now(cx);
        view
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        let id = self.change.record.id.clone();
        let change = self.conversation.upgrade().and_then(|conversation| conversation.read(cx).job_change(&id)).unwrap_or_else(|| self.change.clone());
        let job = self.job_now(cx).or_else(|| self.job.clone());
        if change != self.change || job != self.job {
            (self.change, self.job) = (change, job);
            cx.notify();
        }
    }

    fn job_now(&self, cx: &App) -> Option<String> {
        let bot = self.change.record.open.as_deref()?.strip_prefix("bot:")?;
        let Reading::Ready(bots) = self.bots.as_ref()?.read(cx).bots() else { return None };
        bots.bots.iter().find(|each| each.id == bot).map(|bot| bot.job_details.clone())
    }

    /// The change's lines (one from before they were kept: the text it left).
    pub fn lines(&self) -> Vec<MarkedLine> {
        let Some(change) = self.change.record.job() else { return Vec::new() };
        if !change.marked.is_empty() { return change.marked.clone(); }
        change.now.as_deref().unwrap_or_default().lines().map(|line| MarkedLine::Same { text: line.to_owned() }).collect()
    }

    /// Whether `job` is the text without what's marked `mark`: what the change left, or found.
    fn is_without(&self, mark: Mark, job: &str) -> bool {
        job.trim() == self.lines().iter().filter_map(|line| line.without(mark)).collect::<Vec<_>>().join("\n").trim()
    }

    pub fn stands(&self) -> Stands {
        if self.change.record.undone { return Stands::Undone; }
        if self.change.past.is_some() { return Stands::Past; }
        if self.change.can_undo { return Stands::Current; }
        // (Its box says nothing of an old one any more. As it was before is no other change: its
        // Undo can be here before its box has said so.)
        let past = self.job.as_ref().is_some_and(|job| !self.is_without(Mark::Removed, job) && !self.is_without(Mark::Added, job));
        if past { Stands::Past } else { Stands::Current }
    }

    /// Where changes start: lines changed one after another are one place.
    fn stops(&self) -> Vec<usize> {
        let lines = self.lines();
        (0..lines.len()).filter(|at| !lines[*at].is_same() && (*at == 0 || lines[at - 1].is_same())).collect()
    }

    /// How many things changed: each stretch of what came and went with nothing kept within.
    fn count(&self) -> usize {
        let lines = self.lines();
        let marks = lines.iter().flat_map(|line| line.runs().into_iter().map(|(mark, text)| (mark, text.trim().is_empty())));
        let (mut count, mut changing) = (0, false);
        for (mark, empty) in marks {
            if mark == Mark::Same && empty { continue; }
            if mark != Mark::Same && !changing { count += 1; }
            changing = mark != Mark::Same;
        }
        count
    }

    fn go_to(&mut self, at: usize, cx: &mut Context<Self>) {
        self.at = at;
        if let Some(line) = self.stops().get(at) { self.scroll.scroll_to_top_of_item(*line); }
        cx.notify();
    }

    /// What its bar says of the change itself.
    fn says_what(&self) -> String {
        let count = match self.count() { 0 => "Changed".to_owned(), 1 => "1 change".to_owned(), count => format!("{count} changes") };
        match self.change.record.at.filter(|_| !(self.tight && self.stands() == Stands::Past)).map(crate::time::clock) { Some(when) => format!("{count}, {when}"), None => count }
    }

    /// And of how it stands, unless that's as it left the job.
    fn says_since(&self) -> Option<&'static str> {
        match self.stands() {
            Stands::Current => None,
            Stands::Undone => Some("Undone"),
            Stands::Past => Some("Changed again since"),
        }
    }

    /// All its bar says.
    pub fn says(&self) -> String {
        let what = self.says_what();
        match self.says_since() { Some(since) => format!("{what} · {since}"), None => what }
    }
}

impl Render for JobView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let paragraphs = self.lines().into_iter().map(|line| {
            let (mut text, mut marks) = (String::new(), Vec::new());
            for (mark, words) in line.runs() {
                let from = text.len();
                text.push_str(words);
                let range = from..text.len();
                match mark {
                    Mark::Removed => marks.push((range, HighlightStyle { color: Some(c.diff_removed), background_color: Some(c.diff_removed_wash), strikethrough: Some(StrikethroughStyle { thickness: px(1.), color: Some(c.diff_removed) }), ..Default::default() })),
                    Mark::Added => marks.push((range, HighlightStyle { color: Some(c.diff_added), background_color: Some(c.diff_added_wash), ..Default::default() })),
                    Mark::Same => {}
                }
            }
            // Only blank lines take the minimum. The column scrolls past the full wrapped text.
            div().flex_none().min_h(space::S3).child(StyledText::new(text).with_highlights(marks))
        }).collect::<Vec<_>>();
        let nothing = paragraphs.is_empty().then(|| div().text_color(c.text_muted).child("This change left the job empty."));
        let stops = self.stops();
        let first = stops.first().copied().filter(|_| self.scroll.bounds().size.height == px(0.));
        let (at, stops) = (self.at, stops.len());
        let step = |id: &'static str, icon, tip: &'static str, to: Option<usize>, cx: &mut Context<Self>| {
            div().debug_selector(move || id.into()).child(Button::icon_only(id, icon, tip).ghost().quiet().size(ButtonSize::Small).disabled(to.is_none())
                .on_click(cx.listener(move |this, _, _, cx| if let Some(to) = to { this.go_to(to, cx) })))
        };
        let (before, next) = (at.checked_sub(1), Some(at + 1).filter(|next| *next < stops));
        let (view, tight) = (cx.entity().downgrade(), self.tight);
        let bar = div().on_children_prepainted(move |parts, _, cx| {
            let now = parts.first().is_some_and(|said| said.size.width < ROOM);
            if now != tight {
                let view = view.clone();
                cx.defer(move |cx| { view.update(cx, |this, cx| { this.tight = now; cx.notify(); }).ok(); });
            }
        }).flex().flex_none().items_center().gap(space::S1).h(px(36.)).pl(space::S4).pr(space::S2).border_b_1().border_color(c.border)
            .child(div().flex_1().min_w_0().flex().gap(space::S1).text_ui(TypeSize::Small).text_color(c.text_muted)
                .child(div().min_w_0().truncate().child(self.says_what()))
                .children(self.says_since().map(|since| div().debug_selector(|| "job-since".into()).flex_none().child(format!("· {since}")))))
            .when(stops > 1, |d| d.child(step("job-before", IconName::ArrowUp, "Previous change", before, cx)).child(step("job-next", IconName::ArrowDown, "Next change", next, cx)))
            .when(self.change.can_undo, |d| d.child(div().debug_selector(|| "job-undo".into()).child(Button::new("job-undo", "Undo").ghost().size(ButtonSize::Small).loading(self.change.pressed)
                .on_click(cx.listener(|this, _, _, cx| {
                    let id = this.change.record.id.clone();
                    this.conversation.update(cx, |conversation, cx| conversation.undo_job_change(&id, cx)).ok();
                })))));
        let failed = self.change.failed.clone().map(|why| div().flex_none().px(space::S4).py(space::S2).text_ui(TypeSize::Small).text_color(c.danger).child(SharedString::from(why)));
        // GPUI scrolls relative to the previous viewport. On opening, its top isn't known
        // until the paragraphs and their panel have both been laid out.
        div().size_full().flex().flex_col().when_some(first, |d, line| {
            let scroll = self.scroll.clone();
            d.on_children_prepainted(move |_, window, _| {
                if let Some(row) = scroll.bounds_for_item(line) {
                    let y = (scroll.bounds().top() - row.top()).max(-scroll.max_offset().y);
                    if y != scroll.offset().y {
                        scroll.set_offset(gpui::point(px(0.), y));
                        window.refresh();
                    }
                }
            })
        }).child(bar).children(failed).child(
            div().id("job-text").debug_selector(|| "job-text".into()).flex_1().min_h_0().overflow_y_scroll().track_scroll(&self.scroll).px(space::S4).py(space::S4).flex().flex_col().gap(space::S1)
                .text_ui(TypeSize::Body).line_height(px(22.)).text_color(c.text).children(nothing).children(paragraphs))
    }
}
