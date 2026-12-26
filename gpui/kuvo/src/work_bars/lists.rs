//! What a line opens, in the lines' place: every session, command, wake-up, file, picture or side
//! chat, each with its whole title. (Subagents open in the side panel, which has their list.)

use super::card::{Asked, LIST_FIRST};
use super::held::PICTURES;
use super::lines::PICTURE_GAP;
use super::*;

/// How many that ended since you last looked show whole: of more, the first few.
const SINCE_MOST: usize = 12;

impl ActivityCard {
    /// `section`'s list.
    pub(super) fn list(&self, section: Section, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        let selector = format!("activity-all-{}", section.id());
        let list = div().debug_selector(move || selector).w_full().min_w_0().flex().flex_col();
        let list = match section {
            Section::Sessions => self.session_list(list, bars, cx),
            Section::Processes => self.command_list(list, bars, cx),
            Section::WakeUps => self.wake_list(list, bars, cx),
            Section::Outputs => self.file_list(list, bars, cx),
            Section::Pictures => self.picture_list(list, cx),
            Section::SideChats => self.side_list(list, bars, cx),
            Section::Subagents | Section::Context => list,
        };
        list.children(self.failure(bars)).into_any_element()
    }

    /// What needs you, what failed, what ended since you last looked and what's at work, each the
    /// latest first; then the rest, once asked for. A search looks through them all.
    fn session_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let list = list.when(bars.active_rows.len() + bars.recent_rows.len() > LIST_FIRST, |d| {
            d.child(div().px(ROW_SIDE).pb(space::S1).child(kuvo_ui::SearchField::new("activity-search", &self.search).filled().dense()))
        });
        if !query.is_empty() {
            return self.found_sessions(list, &query, bars, cx);
        }
        let (asking, working): (Vec<_>, Vec<_>) = bars.active_rows.iter().partition(|row| row.standing() == Standing::Waiting);
        let of = |group: EndedGroup| bars.recent_rows.iter().filter(move |row| row.group == group).collect::<Vec<_>>();
        let (mut failed, since, earlier) = (of(EndedGroup::Failed), of(EndedGroup::New), of(EndedGroup::Earlier));
        // (Those from longer ago come ahead of the rest.)
        failed.sort_by(|a, b| b.ended.total_cmp(&a.ended));
        let since_all = bars.since_visit().max(since.len());
        let since_shown = if self.since_whole || since_all <= SINCE_MOST { since.len() } else { since.len().min(LIST_FIRST) };
        let (total, cut) = bars.ended();
        let (older, more) = (bars.older_shown(), bars.is_more_older());
        let earlier_all = total.saturating_sub(since_all + failed.len()).max(earlier.len());
        let shown = earlier.len().min(self.earlier_shown(bars, cx));
        let nothing_new = asking.is_empty() && failed.is_empty() && since_all == 0 && working.is_empty();
        let entry = |row: &SessionRow| self.listed_session(bars, row, cx);
        let head = |group: &'static str, words: &'static str| {
            div().debug_selector(move || format!("activity-group-{group}")).px(ROW_SIDE).pt(space::S3).pb(space::S1)
                .text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_muted).child(words)
        };
        // (The one that failed to be read says so where more was asked for.)
        let why = older.failed.then_some("Couldn’t load older sessions");
        list.when(nothing_new && total == 0 && earlier.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-sessions-none", "No sessions.").dense()))
            .when(!asking.is_empty(), |d| d.child(head("asking", "Needs you")).children(asking.iter().map(|row| entry(row))))
            // (Its time alone: what it is stands over it.)
            .when(!failed.is_empty(), |d| d.child(head("failed", "Failed")).children(failed.iter().map(|row| self.session_entry(bars, row, None, cx).value(row.short.clone(), Voice::Quiet).listed())))
            .when(since_all > 0, |d| {
                d.child(head("since", "Since your last visit"))
                    .children(self.since_rows.rows(&self.scroll, since_shown, |at| entry(since[at]).into_any_element()))
                    .when(since_all > since_shown, |d| {
                        let failed = why.filter(|_| self.since_whole);
                        let button = if failed.is_some() { "Try Again".to_owned() } else { format!("Show {} More", since_all - since_shown) };
                        d.child(div().px(ROW_SIDE).py(space::S1).flex().items_center().gap(space::S2)
                            .child(Button::new("activity-since-more", button).ghost().quiet().hanging().size(ButtonSize::Small).label_size(TypeSize::Caption)
                                .loading(self.since_whole && older.reading).on_click(cx.listener(|this, _, _, cx| this.show_since(cx))))
                            .children(failed.map(|why| div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.danger).child(why))))
                    })
            })
            .when(!working.is_empty(), |d| d.child(head("working", "Working")).children(working.iter().map(|row| entry(row))))
            .when(shown > 0 && !nothing_new, |d| d.child(head("earlier", "Earlier sessions")))
            .children(self.ended_rows.rows(&self.scroll, shown, |at| entry(earlier[at]).into_any_element()))
            .when(earlier_all > shown, |d| {
                let words = if shown == 0 { "Earlier sessions".to_owned() } else { format!("{shown} of {earlier_all}{}", if cut { "+" } else { "" }) };
                let failed = why.filter(|_| shown > 0 && earlier.len() <= shown);
                let reading = older.reading && self.earlier_shown(bars, cx) > 0;
                d.when(shown == 0, |d| d.child(div().h(space::S2)))
                    .when(more || earlier.len() > shown, |d| d.child(crate::older::foot("activity", words, reading, failed, cx.listener(|this, _, _, cx| this.show_older(cx)), cx)))
            })
            // COMPAT(2027-03-22): an older box lists only its latest. Goes with the app's other old-box fallbacks.
            .when(cut && shown > 0 && earlier.len() <= shown, |d| d.child(note("The latest 60. Older ones show once Kuvo there is updated.", cx)))
    }

    /// How many of those from before you last looked it shows: some from the start where there's
    /// nothing else to show.
    pub(super) fn earlier_shown(&self, bars: &WorkBars, cx: &App) -> usize {
        let rest = !self.search.read(cx).text().trim().is_empty() || !bars.active_rows.is_empty() || bars.since_visit() > 0
            || bars.recent_rows.iter().any(|row| row.group != EndedGroup::Earlier);
        if rest { self.shown_most } else { self.shown_most.max(LIST_FIRST) }
    }

    /// Those whose title has `query`, those at work first.
    fn found_sessions(&self, list: gpui::Div, query: &str, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let found = |row: &&SessionRow| row.title.to_lowercase().contains(query);
        let mut live: Vec<_> = bars.active_rows.iter().filter(found).collect();
        live.sort_by_key(|row| row.standing());
        let ended: Vec<_> = bars.recent_rows.iter().filter(found).collect();
        let shown = ended.len().min(self.shown_most);
        let (_, cut) = bars.ended();
        let (older, more) = (bars.older_shown(), bars.is_more_older());
        list.when(live.is_empty() && ended.is_empty() && !more, |d| {
            d.child(kuvo_ui::Empty::new("activity-sessions-none", if cut { "No match in the latest 60." } else { "No matching sessions." }).dense())
        })
        .children(live.iter().map(|row| self.listed_session(bars, row, cx)))
        .when(!live.is_empty() && !ended.is_empty(), |d| d.child(rule("activity-sessions-divider")))
        .children(self.ended_rows.rows(&self.scroll, shown, |at| self.listed_session(bars, ended[at], cx).into_any_element()))
        .when(ended.len() > shown || more, |d| {
            // (How many match isn't known until the box has gone through them all.)
            let words = match more {
                true if older.reading => "Searching older sessions…".to_owned(),
                true => format!("{shown} found so far"),
                false => format!("{shown} of {} found", ended.len()),
            };
            let failed = (older.failed && ended.len() <= shown).then_some("Couldn’t search older sessions");
            d.child(crate::older::foot("activity", words, older.reading, failed, cx.listener(|this, _, _, cx| this.show_older(cx)), cx))
        })
    }

    fn listed_session(&self, bars: &WorkBars, row: &SessionRow, cx: &Context<Self>) -> SummaryEntry {
        let how = match row.state {
            WorkState::Failed => Some("failed"),
            WorkState::Stopped => Some("stopped"),
            _ => None,
        };
        let words: Vec<&str> = how.into_iter().chain(row.short.as_deref()).collect();
        self.session_entry(bars, row, (!words.is_empty()).then(|| words.join(", ")), cx).listed()
    }

    /// What its agent left running, each opening what it prints in the side panel.
    fn command_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let c = &cx.theme().colors;
        let commands = &bars.background.commands;
        list.when(commands.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-processes-none", "Nothing running.").dense()))
            .children(commands.iter().map(|command| {
                let title = command.title();
                // (Its first line is its title where its agent said nothing of it: once is enough.)
                let line = command.command.lines().map(str::trim).find(|line| !line.is_empty()).unwrap_or_default().to_owned();
                let ago = command.started_short.clone().or_else(|| {
                    // COMPAT(2027-03-11): an older box says only when it started. Goes with the app's other old-box fallbacks.
                    Some(crate::time::relative(command.started, bars.now(), crate::time::Direction::Past).short).filter(|ago| !ago.is_empty())
                });
                let entry = SummaryEntry::new(format!("activity-process-{}", command.id), title.clone())
                    .listed()
                    .lead(Some(Icon::new(IconName::Terminal).size(IconSize::Nav).color(c.icon)))
                    .value(ago, Voice::Quiet);
                let (session, opened) = (bars.session.clone(), command.clone());
                entry.typed_detail((line != title).then_some(line)).on_click(cx.listener(move |this, _, window, cx| {
                    let arrival = crate::panel::Arrival::Process { session: session.clone(), command: opened.clone() };
                    this.open_in_panel(arrival, window, cx);
                })).into_any_element()
            }))
    }

    /// Its wake-ups, the next first, then what it checks now and then. Cancelling one, or
    /// allowing one that waits, asks in its own place.
    fn wake_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let schedule = match &self.wakes {
            Heard::Now(schedule) => schedule,
            heard => return list.child(unread(heard, "activity-wake-ups-note", "Couldn’t read its wake-ups.")),
        };
        let mut wakes: Vec<_> = schedule.wakes.iter().collect();
        wakes.sort_by(|a, b| a.due.total_cmp(&b.due));
        let when = |words: &Option<String>| Some(if schedule.paused { "paused".to_owned() } else { words.clone()? });
        let rows = wakes.into_iter().map(|wake| {
            (format!("wake-{}", wake.id), wake.summary.clone(), repeats(wake.every.as_deref()), when(&wake.due_words), wake.cancel_key.clone().map(Cancel::Wake), None)
        }).chain(schedule.watches.iter().map(|watch| {
            let every = repeats(Some(&watch.every));
            let every = every.strip_prefix("Every").map_or(every.clone(), |rest| format!("Checks every{rest}"));
            (format!("watch-{}", watch.letters), watch.summary.clone(), every, when(&watch.next_words), Some(Cancel::Watch(watch.letters.clone())), watch.waits.as_ref().map(|waits| (watch.letters.clone(), waits)))
        }));
        list.when(schedule.wakes.is_empty() && schedule.watches.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-wake-ups-none", "Nothing planned.").dense()))
            .children(self.not_done.clone().map(|why| {
                div().px(ROW_SIDE).pb(space::S1).child(kuvo_ui::Notice::said("activity-cancel-failure", kuvo_ui::Tone::Warning, why))
            }))
            .children(rows.map(|(id, title, every, when, cancel, waits)| {
                let checks = matches!(cancel, Some(Cancel::Watch(_)));
                let cancel = cancel.map(Asked::Cancel);
                let keep = |cx: &Context<Self>| {
                    let this = cx.weak_entity();
                    move |_: &mut Window, cx: &mut App| {
                        this.update(cx, |this, cx| {
                            this.asking = None;
                            cx.notify();
                        }).ok();
                    }
                };
                if cancel.is_some() && cancel == self.asking {
                    let (question, go) = if checks { ("Stop this check?", "Stop") } else { ("Cancel this wake-up?", "Cancel It") };
                    let stop = cx.weak_entity();
                    return SummaryQuestion::new(id, question, title, go)
                        .on_keep(keep(cx))
                        .on_go(move |_, cx| {
                            stop.update(cx, |this, cx| this.cancel_asked(cx)).ok();
                        })
                        .into_any_element();
                }
                // (Nothing is allowed of a computer that can't be reached: what it says may be old.)
                let allow = waits.as_ref().and_then(|(letters, waits)| Some((letters.clone(), waits.allow.as_ref().filter(|_| !bars.background_failed)?)));
                if let Some((letters, allow)) = allow.clone().filter(|(letters, _)| self.asking == Some(Asked::Allow(letters.clone()))) {
                    let (this, check) = (cx.weak_entity(), allow.check.clone());
                    return SummaryQuestion::allows(id, allow.question.clone(), allow.about.clone(), allow.check.clone())
                        .on_keep(keep(cx))
                        .on_go(move |_, cx| {
                            this.update(cx, |this, cx| this.allow(letters.clone(), check.clone(), cx)).ok();
                        })
                        .into_any_element();
                }
                let going = cancel.is_some() && cancel == self.doing;
                let allowing = waits.as_ref().is_some_and(|(letters, _)| self.doing == Some(Asked::Allow(letters.clone())));
                let busy = self.doing.is_some();
                let ask = |button: Button, asked: Asked| {
                    button.size(ButtonSize::Small).disabled(busy).on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        (this.asking, this.not_done) = (Some(asked.clone()), None);
                        cx.notify();
                    }))
                };
                let stop = cancel.filter(|_| !going && !allowing).map(|cancel| {
                    ask(Button::icon_only(SharedString::from(format!("{id}-cancel")), IconName::Close, if checks { "Stop this check" } else { "Cancel this wake-up" }).ghost().quiet(), cancel)
                });
                let offer = allow.filter(|_| !going && !allowing).map(|(letters, _)| ask(Button::new(SharedString::from(format!("{id}-allow")), "Allow…"), Asked::Allow(letters)));
                let value = if going { Some(if checks { "stopping…" } else { "canceling…" }.to_owned()) } else if allowing { Some("allowing…".to_owned()) } else { when };
                let entry = SummaryEntry::new(id.clone(), title).listed();
                match waits {
                    Some((_, waits)) if waits.allow.is_some() => entry.waits(waits.words.clone()),
                    Some((_, waits)) => entry.detail(Some(waits.words.clone())),
                    None => entry.detail(Some(every)),
                }
                    .value(value, Voice::Quiet)
                    .action(stop)
                    .offer(offer)
                    .pointed(self.is_posed(&id))
                    .into_any_element()
            }))
            .when(bars.background_failed, |d| d.child(rule("activity-wake-ups-divider")).child(note("Can’t be reached, as last heard", cx)))
    }

    /// The files it made, the newest first, each opening its preview.
    fn file_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let c = &cx.theme().colors;
        if self.outputs.now().is_none() {
            return list.child(unread(&self.outputs, "activity-outputs-note", "Couldn’t read its files."));
        }
        let read = self.files().count();
        let shown = read.min(self.shown_most);
        let folders = telling_folders(self.outputs.now().map(|page| page.artifacts.as_slice()).unwrap_or_default());
        list.when(read == 0 && !self.more_files(), |d| d.child(kuvo_ui::Empty::new("activity-outputs-none", "No files.").dense()))
            .children(self.files().take(shown).map(|file| {
                let clicked = file.clone();
                let age = file.updated.map(|at| crate::time::relative(at * 1000., bars.now(), crate::time::Direction::Past).short).filter(|age| !age.is_empty());
                SummaryEntry::new(format!("activity-output-{}", file.id), file.name.clone())
                    .listed()
                    .lead(Some(Icon::new(output_icon(file)).size(IconSize::Nav).color(c.icon)))
                    .detail(folders.get(&file.id).cloned())
                    .value(age, Voice::Quiet)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
            }))
            .when(read > shown || self.more_files(), |d| d.child(self.older(shown_of(shown, self.file_count()), self.more.is_some(), cx)))
    }

    /// Its pictures, the newest first, each opening the image viewer among all of them.
    fn picture_list(&self, list: gpui::Div, cx: &Context<Self>) -> gpui::Div {
        if self.output_pictures.is_none() && self.outputs.now().is_none() {
            return list.child(unread(&self.outputs, "activity-pictures-note", "Couldn’t read its pictures."));
        }
        let read = self.pictures().count();
        let shown: Vec<&Artifact> = self.pictures().take(self.shown_most).collect();
        list.when(read == 0 && !self.more_pictures(), |d| d.child(kuvo_ui::Empty::new("activity-pictures-none", "No pictures.").dense()))
            .child(div().debug_selector(|| "activity-images-grid".into()).px(ROW_SIDE).py(space::S1).flex().flex_col().gap(PICTURE_GAP).children(shown.chunks(PICTURES).map(|row| self.picture_tiles(row, cx))))
            .when(read > shown.len() || self.more_pictures(), |d| {
                d.child(self.older(shown_of(shown.len(), self.picture_count()), self.more.is_some() || self.picture_more.is_some(), cx))
            })
    }

    /// Its side chats, the latest first, each opening its tab in the side panel.
    fn side_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let c = &cx.theme().colors;
        let sides = match &self.side {
            Heard::Now(side) => &side.sides,
            heard => return list.child(unread(heard, "activity-side-chats-note", "Couldn’t read its side chats.")),
        };
        list.when(sides.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-side-chats-none", "No side chats.").dense()))
            .children(sides.iter().map(|side| {
                let id = side.session.clone();
                let age = Some(crate::time::relative(side.created, bars.now(), crate::time::Direction::Past).short).filter(|age| !age.is_empty());
                SummaryEntry::new(format!("activity-side-chat-{id}"), side.title.clone())
                    .listed()
                    .lead(Some(Icon::new(IconName::Message).size(IconSize::Nav).color(c.icon)))
                    .value(if side.running { Some("answering…".to_owned()) } else { age }, Voice::Quiet)
                    .on_click(cx.listener(move |this, _, window, cx| this.open_in_panel(crate::panel::Arrival::SideChat(id.clone()), window, cx)))
            }))
    }

    /// A list's foot where it's cut short: how much of it shows, and Show Older.
    fn older(&self, words: String, busy: bool, cx: &Context<Self>) -> gpui::Div {
        crate::older::foot("activity", words, busy, None, cx.listener(|this, _, _, cx| this.show_older(cx)), cx)
    }
}

/// "8 of 41", or "8 shown" where its box doesn't count them.
fn shown_of(shown: usize, all: Option<usize>) -> String {
    all.map_or_else(|| format!("{shown} shown"), |all| format!("{shown} of {all}"))
}

fn rule(selector: &str) -> impl IntoElement + use<> {
    kuvo_ui::Divider::popover().selector(selector).my(space::S1)
}

fn note(words: &'static str, cx: &App) -> gpui::Div {
    div().px(ROW_SIDE).py(space::S1).text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_muted).child(words)
}

/// In a list's place while it's being read, or when it couldn't be.
fn unread<T>(heard: &Heard<T>, id: &'static str, failed: &'static str) -> AnyElement {
    match heard {
        Heard::Not => kuvo_ui::LoadingLabel::new(id, "Reading…").dense().into_any_element(),
        _ => kuvo_ui::CouldntLoad::new(id, failed).then("They show again once its computer answers.").dense().into_any_element(),
    }
}

/// How often a wake-up comes: "Every hour", "Weekdays", "Once".
fn repeats(every: Option<&str>) -> String {
    let Some(every) = every else { return "Once".into() };
    if every == "weekdays" {
        return "Weekdays".into();
    }
    let unit = match every.chars().next_back() {
        Some('m') => "min",
        Some('h') => "hour",
        Some('d') => "day",
        Some('w') => "week",
        _ => return "Repeats".into(),
    };
    match every[..every.len() - 1].parse::<u32>() {
        Ok(1) => format!("Every {unit}"),
        Ok(count) if unit == "min" => format!("Every {count} min"),
        Ok(count) => format!("Every {count} {unit}s"),
        Err(_) => "Repeats".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wake_up_says_how_often_it_comes() {
        for (every, words) in [(None, "Once"), (Some("weekdays"), "Weekdays"), (Some("1h"), "Every hour"), (Some("10m"), "Every 10 min"), (Some("2d"), "Every 2 days"), (Some("1é"), "Repeats"), (Some(""), "Repeats")] {
            assert_eq!(repeats(every), words, "{every:?}");
        }
    }

    #[test]
    fn a_list_cut_short_never_says_a_number_its_box_didnt() {
        assert_eq!((shown_of(8, Some(41)).as_str(), shown_of(8, None).as_str()), ("8 of 41", "8 shown"));
    }
}
