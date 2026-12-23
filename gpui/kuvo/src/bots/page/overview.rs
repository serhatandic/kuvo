use super::*;
use crate::dots::Dot;
use crate::bots::{Headed, computer_name, overview::Tab};
use kuvo_ui::{CouldntLoad, LoadingRows, LoadingText, RowShape};
use kuvo_box::bots::PageRow;
use kuvo_box::wakes::Cancel;

impl BotsView {
    pub(super) fn head(&mut self, bot: &Headed, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let there = !self.unreached();
        let lives = format!("bot-lives-{}", bot.lives);
        let face = space::S8 + space::S6;
        let selector = if self.owner().is_some() {
            format!("elsewhere-head-{}", bot.id)
        } else {
            "bot-head".to_string()
        };
        div()
            .debug_selector(move || selector)
            .pt(space::S8)
            .flex()
            .flex_col()
            .gap(space::S4)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(space::S4)
                    .child(self.avatar(&bot.id, bot.look.as_ref(), there, face, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(space::S1)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(space::S2)
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_ui(TypeSize::Title)
                                            .medium()
                                            .child(bot.name.clone()),
                                    )
                                    .child(Icon::new(IconName::Computer).size(IconSize::Nav).color(c.icon))
                                    .child(
                                        div()
                                            .debug_selector(move || lives)
                                            .truncate()
                                            .text_ui(TypeSize::Small)
                                            .text_color(c.text_muted)
                                            .child(bot.lives.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_ui(TypeSize::Body)
                                    .text_color(c.text_muted)
                                    .child(bot.job.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .self_start()
                            .gap(space::S1)
                            .child(
                                Button::new("bot-chat", "Open Chat")
                                    .icon(IconName::Message)
                                    .on_click(cx.listener(|this, _, _, cx| this.act(Act::Chat, cx))),
                            ),
                    ),
            )
            .children(self.move_status(&bot.id, cx))
            .into_any_element()
    }

    /// The page's views, on a line that stays at its top as they're read.
    pub(super) fn tabs(&self, cx: &mut Context<Self>) -> gpui::Div {
        let end = match self.overview.tab {
            Tab::Job => self.job_end(cx),
            _ => self.standing().map(|words| self.standing_words(words, cx)),
        };
        let tabs = [
            (Tab::Work, "bot-tab-work", "Work"),
            (Tab::Job, "bot-tab-job", "Job"),
            (Tab::Memory, "bot-tab-memory", "Memory"),
            (Tab::Settings, "bot-tab-settings", "Settings"),
        ]
        .into_iter()
        .map(|(tab, id, label)| {
            kuvo_ui::Tab::new(id, label)
                .selected(self.overview.tab == tab)
                .on_click(cx.listener(move |this, _, _, cx| this.pick_tab(tab, cx)))
        });
        div()
            .debug_selector(|| "bot-tab-line".into())
            .h(tab_line())
            .flex()
            .items_end()
            .justify_between()
            .gap(space::S4)
            .border_b_1()
            .border_color(cx.theme().colors.border)
            .child(div().flex_none().child(kuvo_ui::UnderlineTabs::new("bot-tabs").on_rule().tabs(tabs)))
            .children(end.map(|end| div().h_full().min_w_0().flex().items_center().child(end)))
    }

    /// Quiet words at the tab line's end.
    pub(super) fn standing_words(&self, words: String, cx: &App) -> AnyElement {
        let selector = format!("bot-standing-{words}");
        // (On the tabs' own line of words, which stands a little lower than the middle.)
        div().debug_selector(move || selector).pt(space::S1_5).min_w_0().truncate().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_faint).child(words).into_any_element()
    }

    // MARK: A tab that isn't here

    /// The shape of what comes, under the headings it comes under.
    pub(super) fn loading(&self, tab: Tab) -> AnyElement {
        let rows = |id: &'static str, side, count| {
            LoadingRows::new(id, "Loading", RowShape::new(side).spacing(RowSpacing::Dense).ruled().end(space::S8)).count(count)
        };
        let page = div().debug_selector(|| "page-loading".into());
        match tab {
            Tab::Memory => return self.notes_loading(),
            Tab::Work => page
                .child(ListHeader::new("work-loading-sessions", "Sessions"))
                .child(rows("work-loading", space::S5, 4)),
            Tab::Job => page
                .pt(space::S5)
                .max_w(READING_WIDTH)
                .flex()
                .flex_col()
                .gap(space::S6)
                .children(["job-loading-1", "job-loading-2", "job-loading-3"].map(|id| LoadingText::new(id, "Loading"))),
            Tab::Settings => page.pt(space::S2).child(rows("settings-loading", px(0.), 5)),
        }
        .into_any_element()
    }

    /// It couldn't be read: why, and Try Again. It's also asked for again by itself.
    pub(super) fn not_read(&mut self, tab: Tab, words: String, retrying: bool, cx: &mut Context<Self>) -> AnyElement {
        let page = self.snapshot().is_none();
        if page && !self.unreached() {
            self.ask_again_later(cx);
        }
        let name = self.subject().map(|(_, name, _)| name).unwrap_or_default();
        div()
            .pt(space::S3)
            .child(
                CouldntLoad::new(if page { "page-failed" } else { "memory-failed" }, format!("Couldn’t read {name}’s {}", tab.word()))
                    .then(words)
                    .on_retry(cx.listener(|this, _, _, cx| this.act(Act::TryAgain, cx)))
                    .retrying(retrying)
                    .like_rows(super::memory::shape()),
            )
            .into_any_element()
    }

    /// It's on a computer that can't be asked now, and was never read here.
    pub(super) fn out_of_reach(&self, tab: Tab) -> AnyElement {
        let name = self.subject().map(|(_, name, _)| name).unwrap_or_default();
        let computer = self.owner().map(|owner| computer_name(&owner.computer).to_owned()).unwrap_or_default();
        let (is, then) = if tab == Tab::Settings { ("are", "They show when that’s back.") } else { ("is", "It shows when that’s back.") };
        Empty::new("page-away", format!("{name}’s {} {is} on {computer}", tab.word())).then(then).page().into_any_element()
    }

    /// Whether the tab line reached the page's top, and stays there over what's read.
    pub(in crate::bots) fn tabs_stuck(&self) -> bool {
        let Some(ix) = self.items.iter().position(|item| matches!(item, Item::Tabs)) else { return false };
        self.list.logical_scroll_top().item_ix > ix
            || self.list.bounds_for_item(ix).is_some_and(|line| line.top() + OVER_TABS < self.list.viewport_bounds().top())
    }

    pub(super) fn heading(&mut self, id: String, title: String, note: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let mut header = ListHeader::new(SharedString::from(format!("bot-section-{id}")), title).meta(note.unwrap_or_default());
        if let Some(section) = self.snapshot().and_then(|p| p.sections.iter().find(|s| s.id == id))
            && !section.rows.is_empty()
            && (section.note.is_none() || section.partial.is_some() || id == "sources")
            && id != "sessions"
        {
            header = header.count(section.rows.len().to_string());
        }
        // The source picker shares its heading with the saved sources.
        let origin = if id == "sources" { "choices" } else { &id };
        if self.snapshot().is_some_and(|page| page.sections.iter().any(|s| s.id == origin && s.partial.is_some())) {
            self.follow_partial(cx);
            header = header.end_slot(
                Button::new(SharedString::from(format!("bot-section-{id}-retry")), "Try Again")
                    .ghost().size(ButtonSize::Small).loading(self.overview.reading).disabled(self.overview.reading)
                    .on_click(cx.listener(|this, _, _, cx| this.read_overview(cx))),
            );
        }
        if id == "sources"
            && let Some(picker) = self.snapshot().and_then(|p| p.sections.iter().find(|s| s.id == "choices"))
        {
            let choices = picker
                .rows
                .iter()
                .map(|row| (row.title.clone(), row.detail.clone(), Act::Source(row.clone()), false))
                .collect();
            let trigger = Button::new("bot-add-source", picker.title.clone())
                .icon(IconName::Plus)
                .size(ButtonSize::Small)
                .disabled(self.read_only() || self.unreached() || picker.rows.is_empty());
            if let Some(note) = &picker.note {
                header = header.meta(note.clone());
            }
            header = header.end_slot(
                self.menu_popover("bot-source-menu".into(), trigger, choices, false, cx)
                    .align_right(),
            );
        }
        header.into_any_element()
    }

    pub(super) fn work_row(&self, row: PageRow, first: bool, last: bool, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let offline = self.read_only() || self.unreached();
        let id = format!("work-{}", row.id);
        let mark_id = format!("work-{}-{}", row.kind, row.id);
        let mark = match row.kind.as_str() {
            "working" if !offline => Dot::AtWork.mark(format!("work-working-{}", row.id), None, cx),
            "asking" if !offline => Dot::NeedsYou.mark(format!("work-asking-{}", row.id), None, cx),
            "source" => {
                let look = self
                    .bots()
                    .and_then(|bots| bots.bots.iter().find(|b| b.id == row.id))
                    .map(|b| &b.look)
                    .or_else(|| self.listed_there(&row.id).and_then(|bot| bot.look.as_ref()));
                face_or_blank(&row.id, look, space::S5)
            }
            kind => Icon::new(match kind {
                "finished" => IconName::Check,
                "failed" => IconName::Warning,
                "wake" => IconName::Alarm,
                "watch" => IconName::Eye,
                "item" => IconName::List,
                _ => IconName::Message,
            })
            .color(c.icon)
            .into_any_element(),
        };
        let detail = if offline {
            row.old.clone().unwrap_or_else(|| row.detail.clone())
        } else {
            row.detail.clone()
        };
        let mut end = div()
            .flex()
            .gap(space::S3)
            .items_center()
            .text_ui(TypeSize::Small)
            .text_color(c.text_muted);
        if !offline || row.kind == "item" {
            end = end.child(row.meta.clone())
        }
        let opens = matches!(row.action.as_deref(), Some("item" | "session"));
        if let Some(label) = row.label.clone() {
            let confirm = match &self.overview.confirm {
                Some(Cancel::Watch(token)) if row.kind == "watch" => row.action.as_ref() == Some(token),
                Some(Cancel::Wake(token)) if row.kind == "wake" => row.action.as_ref() == Some(token),
                _ => false,
            };
            if confirm {
                end = end.child(
                    Button::new("bot-keep", "Keep")
                        .ghost()
                        .size(ButtonSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.overview.confirm = None;
                            cx.notify()
                        })),
                );
            }
            let action = row.clone();
            end = end.child(
                Button::new(
                    SharedString::from(format!("action-{id}")),
                    if confirm { "Cancel for sure".into() } else { label },
                )
                .size(ButtonSize::Small)
                .disabled(offline || self.is_busy("work"))
                .on_click(cx.listener(move |this, _, _, cx| this.page_action(action.clone(), cx))),
            );
        }
        ListRow::new(SharedString::from(id.clone()), row.title.clone())
            .selector(id)
            .in_card(first, last)
            .spacing(RowSpacing::Dense)
            .start_slot(
                div()
                    .debug_selector(move || mark_id)
                    .size(space::S5)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(mark),
            )
            .when(!detail.is_empty(), |r| r.description(detail))
            .end_slot(end)
            .when(opens, |r| {
                r.tab_stop()
                    .opens(cx.listener(move |this, _, _, cx| this.page_action(row.clone(), cx)))
            })
            .into_any_element()
    }
}
