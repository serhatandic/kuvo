//! The Work tab's rows.
use super::*;
use crate::bots::work::Rest;
use crate::dots::Dot;
use kuvo_box::bots::PageRow;
use kuvo_box::display_words::{WAITING_ON_YOU, counted};
use kuvo_box::wakes::Cancel;
use kuvo_ui::summary::SummaryQuestion;

impl BotsView {
    pub(super) fn heading(&mut self, id: String, title: String, note: Option<String>, first: bool, cx: &mut Context<Self>) -> AnyElement {
        let mut header = ListHeader::new(SharedString::from(format!("bot-section-{id}")), title).meta(note.unwrap_or_default()).ruled(first);
        if self.snapshot().is_some_and(|page| page.sections.iter().any(|section| section.id == id && section.partial.is_some())) {
            self.follow_partial(cx);
            header = header.end_slot(
                Button::new(SharedString::from(format!("bot-section-{id}-retry")), "Try Again")
                    .ghost()
                    .size(ButtonSize::Small)
                    .loading(self.overview.reading)
                    .disabled(self.overview.reading || self.unreached())
                    .on_click(cx.listener(|this, _, _, cx| this.read_overview(cx))),
            );
        }
        header.into_any_element()
    }

    pub(super) fn work_row(&self, row: PageRow, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let there = !self.unreached();
        let id = format!("work-{}", row.id);
        let mark_id = format!("work-{}-{}", row.kind, row.id);
        let mark = match row.kind.as_str() {
            "working" if there => Dot::AtWork.mark(format!("work-working-{}", row.id), None, cx),
            "asking" if there => Dot::NeedsYou.mark(format!("work-asking-{}", row.id), None, cx),
            kind => Icon::new(match kind {
                "finished" => IconName::Check,
                "failed" => IconName::Warning,
                "wake" => IconName::Alarm,
                "watch" => IconName::Eye,
                "queue" => IconName::List,
                _ => IconName::Message,
            })
            .color(c.icon)
            .into_any_element(),
        };
        let drawn = |title: String| ListRow::new(SharedString::from(id.clone()), title).selector(id.clone()).ruled(true).spacing(RowSpacing::Dense).status_mark(div().debug_selector(move || mark_id).child(mark));
        let stops = self.stops(&row);
        if let Some(cancel) = stops.clone().filter(|cancel| self.overview.confirm.as_ref() == Some(cancel)) {
            let (question, go) = if matches!(cancel, Cancel::Watch(_)) { ("Stop this watch?", "Stop It") } else { ("Cancel this wake-up?", "Cancel It") };
            let stopping = self.is_busy("stop");
            return drawn(question.into())
                .description(row.title)
                .end_slot(Button::new("bot-keep", "Keep It").ghost().size(ButtonSize::Small).disabled(stopping).on_click(cx.listener(|this, _, _, cx| this.ask_to_stop(None, cx))))
                .end_slot(Button::new("bot-stop", go).outlined().size(ButtonSize::Small).loading(stopping).disabled(stopping).on_click(cx.listener(move |this, _, _, cx| this.stop_waking(cancel.clone(), cx))))
                .into_any_element();
        }
        // (Asked and allowed only of a computer that's there: what it said before may be old.)
        let allow = row.allow.clone().filter(|_| there && !self.read_only());
        if let Some(allow) = allow.clone().filter(|_| self.overview.allowing.as_ref() == Some(&row.id)) {
            let (keep, go, letters, check) = (cx.weak_entity(), cx.weak_entity(), row.id.clone(), allow.check.clone());
            return div().py(space::S2).child(SummaryQuestion::allows(id, allow.question, allow.about, allow.check)
                .on_keep(move |_, cx| {
                    keep.update(cx, |this, cx| this.ask_to_allow(None, cx)).ok();
                })
                .on_go(move |_, cx| {
                    go.update(cx, |this, cx| this.allow_watch(letters.clone(), check.clone(), cx)).ok();
                }))
                .into_any_element();
        }
        let words = if there { row.detail.clone() } else { row.old.clone().unwrap_or_else(|| row.detail.clone()) };
        let waiting = (there && row.kind == "asking" && words.starts_with(WAITING_ON_YOU)).then(|| 0..WAITING_ON_YOU.len());
        let detail = div().text_ui(TypeSize::Small).text_color(c.text_muted).child(kuvo_ui::small::status_words(words.clone(), waiting, cx));
        // (When it next wakes is that computer's to say, and it isn't there.)
        let meta = if there { row.meta.clone() } else { String::new() };
        let meta_id = format!("{id}-{meta}");
        let drawn = drawn(row.title.clone())
            .when(!words.is_empty(), |row| row.description_element(detail))
            .when(!meta.is_empty(), |row| row.end_slot(div().debug_selector(move || meta_id).max_w(px(280.)).truncate().text_ui(TypeSize::Caption).text_color(if allow.is_some() { c.warning_text } else { c.text_faint }).child(meta)))
            .when(allow.is_some(), |drawn| {
                let letters = row.id.clone();
                drawn.end_slot(Button::new(SharedString::from(format!("{id}-allow")), "Allow…").size(ButtonSize::Small).loading(self.is_busy("stop")).disabled(self.is_busy("stop")).on_click(cx.listener(move |this, _, _, cx| this.ask_to_allow(Some(letters.clone()), cx))))
            });
        if let Some(cancel) = stops {
            let label = if row.kind == "watch" { "Stop This Watch" } else { "Cancel This Wake-up" };
            let this = cx.entity();
            let more = SharedString::from(format!("action-{id}"));
            return drawn
                .end_slot(
                    PopoverMenu::button(SharedString::from(format!("{id}-menu")), Button::icon_only(more, IconName::More, "More").ghost().size(ButtonSize::Small).disabled(self.is_busy("stop")), move |_, cx| {
                        let (this, cancel) = (this.clone(), cancel.clone());
                        cx.new(|cx| Menu::new(cx).entry(MenuEntry::new(label).on_select(move |_, cx| this.update(cx, |this, cx| this.ask_to_stop(Some(cancel.clone()), cx)))))
                    })
                    .align_right(),
                )
                .into_any_element();
        }
        match row.action.as_deref() {
            Some("session" | "queue") => drawn.tab_stop().opens(cx.listener(move |this, _, _, cx| this.open_work(&row, cx))).into_any_element(),
            _ => drawn.into_any_element(),
        }
    }

    /// Under the sessions listed: the way to the others, or where they are.
    pub(super) fn more_sessions(&self, shown: usize, rest: Rest, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let of = |all: Option<usize>| all.map_or_else(|| format!("{} shown", counted(shown)), |all| format!("{} of {}", counted(shown), counted(all.max(shown))));
        let quiet = |words: String| div().pl(space::S5 + space::S3).text_ui(TypeSize::Body).text_color(c.text_muted).child(words);
        let (words, busy, failed) = match rest {
            Rest::Folded(label) => {
                return ListRow::new("more-sessions", "")
                    .selector("more-sessions")
                    .ruled(true)
                    .spacing(RowSpacing::Dense)
                    .body(quiet(label))
                    .tab_stop()
                    .on_click(cx.listener(|this, _, _, cx| this.show_sessions(cx)))
                    .into_any_element();
            }
            Rest::Away(words) => return div().debug_selector(|| "sessions-away".into()).py(space::S3).child(quiet(words).text_ui(TypeSize::Small)).into_any_element(),
            Rest::Reading(all) => (of(all), true, None),
            Rest::More(all) => (of(all), false, None),
            Rest::Failed => (String::new(), false, Some("Couldn’t load older sessions")),
        };
        crate::older::foot("sessions", words, busy, failed, cx.listener(|this, _, _, cx| this.show_sessions(cx)), cx).pl(space::S5 + space::S3).h(px(44.)).into_any_element()
    }

    /// It has nothing under way: what to give it, and where.
    pub(super) fn no_work(&self, name: String, cx: &mut Context<Self>) -> AnyElement {
        if let Some(computer) = self.last_known() {
            return Empty::new("work-none", format!("Nothing under way when {computer} was last online"))
                .then(format!("What {name} does now shows when {computer} is back."))
                .page()
                .into_any_element();
        }
        Empty::new("work-none", "Nothing under way")
            .then(format!("Give {name} a first task, or something to do again and again, like “Every Monday at 9, tell me what happened last week.”"))
            .action(Button::new("work-open-chat", "Open Chat").icon(IconName::Message).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.act(Act::Chat, cx))))
            .page()
            .into_any_element()
    }
}
