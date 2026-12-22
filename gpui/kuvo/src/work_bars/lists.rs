//! What a line opens, in the lines' place: every session, command, wake-up, file, picture or side
//! chat, each with its whole title. (Subagents open in the side panel, which has their list.)

use super::card::LIST_FIRST;
use super::held::PICTURES;
use super::lines::PICTURE_GAP;
use super::*;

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

    /// Those at work, what waits on you first, then those that ended, the latest first; a search
    /// over them all once there are many.
    fn session_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let query = self.search.read(cx).text().trim().to_lowercase();
        let found = |row: &&SessionRow| query.is_empty() || row.title.to_lowercase().contains(&query);
        let all = bars.active_rows.len() + bars.recent_rows.len();
        let mut live: Vec<_> = bars.active_rows.iter().filter(found).collect();
        live.sort_by_key(|row| row.standing());
        let ended: Vec<_> = bars.recent_rows.iter().filter(found).collect();
        let shown = ended.len().min(self.shown_most);
        let (total, cut) = bars.ended();
        let (older, more) = (bars.older_shown(), bars.is_more_older());
        let entry = |row: &SessionRow| {
            let how = match row.state {
                WorkState::Failed => Some("failed"),
                WorkState::Stopped => Some("stopped"),
                _ => None,
            };
            let words: Vec<&str> = how.into_iter().chain(row.short.as_deref()).collect();
            self.session_entry(bars, row, (!words.is_empty()).then(|| words.join(", ")), cx).listed()
        };
        list.when(bars.recent_rows.len() > LIST_FIRST, |d| {
            d.child(div().px(ROW_SIDE).pb(space::S1).child(kuvo_ui::SearchField::new("activity-search", &self.search).filled().dense()))
        })
        .when(live.is_empty() && ended.is_empty() && !more, |d| {
            let none = if all == 0 { "No sessions." } else if cut { "No match in the latest 60." } else { "No matching sessions." };
            d.child(kuvo_ui::Empty::new("activity-sessions-none", none).dense())
        })
        .children(live.iter().map(|row| entry(row)))
        .when(!live.is_empty() && !ended.is_empty(), |d| d.child(rule("activity-sessions-divider")))
        .children(self.ended_rows.rows(&self.scroll, shown, |at| entry(ended[at]).into_any_element()))
        .when(ended.len() > shown || more, |d| {
            let searching = !query.is_empty();
            // (How many match isn't known until the box has gone through them all.)
            let words = match (searching, more) {
                (true, true) if older.reading => "Searching older sessions…".to_owned(),
                (true, true) => format!("{shown} found so far"),
                (true, false) => format!("{shown} of {} found", ended.len()),
                (false, _) => format!("{shown} of {total}{} finished", if cut { "+" } else { "" }),
            };
            let failed = (older.failed && ended.len() <= shown).then_some(if searching { "Couldn’t search older sessions" } else { "Couldn’t load older sessions" });
            d.child(crate::older::foot("activity", words, older.reading, failed, cx.listener(|this, _, _, cx| this.show_older(cx)), cx))
        })
        // COMPAT(2027-03-22): an older box lists only its latest. Goes with the app's other old-box fallbacks.
        .when(cut && query.is_empty() && ended.len() <= shown, |d| d.child(note("The latest 60. Older ones show once Kuvo there is updated.", cx)))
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
                if let Some(task) = &command.grok_task {
                    return entry.detail(Some(format!("Grok task {task}"))).into_any_element();
                }
                let (session, opened) = (bars.session.clone(), command.clone());
                entry.typed_detail((line != title).then_some(line)).on_click(cx.listener(move |this, _, window, cx| {
                    let arrival = crate::panel::Arrival::Process { session: session.clone(), command: opened.clone() };
                    this.open_in_panel(arrival, window, cx);
                })).into_any_element()
            }))
            .when(commands.iter().any(|command| command.grok_task.is_some()), |d| {
                d.child(div().debug_selector(|| "activity-grok-hint".into()).px(ROW_SIDE).py(space::S1).text_ui(TypeSize::Caption).text_color(c.text_muted)
                    .child("Ask Grok to stop a task by its ID."))
            })
    }

    /// Its wake-ups, the next first, then what it checks now and then. Cancelling one asks in its
    /// own place.
    fn wake_list(&self, list: gpui::Div, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let schedule = match &self.wakes {
            Heard::Now(schedule) => schedule,
            heard => return list.child(unread(heard, "activity-wake-ups-note", "Couldn’t read its wake-ups.")),
        };
        let mut wakes: Vec<_> = schedule.wakes.iter().collect();
        wakes.sort_by(|a, b| a.due.total_cmp(&b.due));
        let when = |words: &Option<String>| Some(if schedule.paused { "paused".to_owned() } else { words.clone()? });
        let rows = wakes.into_iter().map(|wake| {
            (format!("wake-{}", wake.id), wake.summary.clone(), repeats(wake.every.as_deref()), when(&wake.due_words), wake.cancel_key.clone().map(Cancel::Wake))
        }).chain(schedule.watches.iter().map(|watch| {
            let every = repeats(Some(&watch.every));
            let every = every.strip_prefix("Every").map_or(every.clone(), |rest| format!("Checks every{rest}"));
            (format!("watch-{}", watch.letters), watch.summary.clone(), every, when(&watch.next_words), Some(Cancel::Watch(watch.letters.clone())))
        }));
        list.when(schedule.wakes.is_empty() && schedule.watches.is_empty(), |d| d.child(kuvo_ui::Empty::new("activity-wake-ups-none", "Nothing planned.").dense()))
            .children(self.cancel_failed.clone().map(|why| {
                div().px(ROW_SIDE).pb(space::S1).child(kuvo_ui::Notice::said("activity-cancel-failure", kuvo_ui::Tone::Warning, why))
            }))
            .children(rows.map(|(id, title, every, when, cancel)| {
                let checks = matches!(cancel, Some(Cancel::Watch(_)));
                if cancel.is_some() && cancel == self.asking {
                    let (question, go) = if checks { ("Stop this check?", "Stop") } else { ("Cancel this wake-up?", "Cancel It") };
                    let (keep, stop) = (cx.weak_entity(), cx.weak_entity());
                    return SummaryQuestion::new(id, question, title, go)
                        .on_keep(move |_, cx| {
                            keep.update(cx, |this, cx| {
                                this.asking = None;
                                cx.notify();
                            }).ok();
                        })
                        .on_go(move |_, cx| {
                            stop.update(cx, |this, cx| this.cancel_asked(cx)).ok();
                        })
                        .into_any_element();
                }
                let going = cancel.is_some() && cancel == self.canceling;
                let ask = cancel.filter(|_| !going).map(|cancel| {
                    Button::icon_only(SharedString::from(format!("{id}-cancel")), IconName::Close, if checks { "Stop this check" } else { "Cancel this wake-up" })
                        .ghost().quiet().size(ButtonSize::Small).disabled(self.canceling.is_some())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            (this.asking, this.cancel_failed) = (Some(cancel.clone()), None);
                            cx.notify();
                        }))
                });
                SummaryEntry::new(id.clone(), title).listed().detail(Some(every))
                    .value(if going { Some(if checks { "stopping…" } else { "canceling…" }.to_owned()) } else { when }, Voice::Quiet)
                    .action(ask)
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
