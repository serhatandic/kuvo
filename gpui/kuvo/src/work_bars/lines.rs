//! The card's lines: a section each, saying what's going on in it, with the sessions at work and
//! the latest pictures under theirs, then the context and the foot.

use super::held::{PICTURES, Standing};
use super::*;

/// The most agents' marks beside the subagents' words, each once.
const SUBAGENT_MARKS: usize = 3;
/// How tall a picture is, in the card's one row of them and in their list.
pub(super) const PICTURE: Pixels = px(58.);
/// Between two pictures.
pub(super) const PICTURE_GAP: Pixels = space::S1_5;

impl ActivityCard {
    /// Whether `section` has something to say: a section with nothing in it has no line.
    pub(super) fn says(&self, section: Section, bars: &WorkBars, cx: &Context<Self>) -> bool {
        match section {
            Section::Context => bars.context.is_some() || bars.summarize.is_some(),
            _ => self.line(section, bars, cx).is_some(),
        }
    }

    /// `section`'s line, without what it opens; none where there's nothing in it.
    fn line(&self, section: Section, bars: &WorkBars, cx: &Context<Self>) -> Option<SummaryLine> {
        let c = &cx.theme().colors;
        let now = bars.now();
        let blank = || SummaryLine::new(format!("activity-{}", section.id()), section.title());
        // (Read as something, still being read, or not to be read: nothing is said of one its box
        // doesn't have.)
        fn read<T>(heard: &Heard<T>, blank: impl Fn() -> SummaryLine) -> Result<&T, Option<SummaryLine>> {
            match heard {
                Heard::Now(now) => Ok(now),
                Heard::Not => Err(Some(blank().words("reading…", Voice::Quiet))),
                Heard::Failed => Err(Some(blank().words("couldn’t be read", Voice::Quiet))),
                Heard::Never => Err(None),
            }
        }
        match section {
            Section::Sessions => {
                let line = bars.background.sessions_line(now);
                let dot = match line.mark.as_deref().filter(|_| !bars.background_failed) {
                    Some("waiting") => Some(Dot::NeedsYou.row(cx)),
                    Some("failed") => Some(StatusDot::new(c.danger).size(kuvo_ui::DotSize::Small).into_any_element()),
                    Some("working") => Some(Dot::AtWork.row(cx)),
                    _ => None,
                };
                (line.count > 0).then(|| self.said(blank(), &line).at_least(bars.ended().1)).map(|said| match dot {
                    Some(dot) => said.lead(dot),
                    None => said,
                })
            }
            Section::Processes => {
                let line = bars.background.commands_line(now);
                (line.count > 0).then(|| self.said(blank(), &line))
            }
            Section::Subagents => match read(&self.subagents, blank) {
                Ok(list) => {
                    let line = list.line();
                    (line.count > 0).then(|| self.said(blank(), &line).at_least(crate::panel::subagents::is_cut(list, &self.client)).lead(subagent_marks(list, cx)))
                }
                Err(line) => line,
            },
            Section::WakeUps => match read(&self.wakes, blank) {
                Ok(schedule) => {
                    let line = schedule.line(now);
                    let waits = line.mark.as_deref() == Some("waiting") && !bars.background_failed;
                    (line.count > 0).then(|| self.said(blank(), &line)).map(|said| if waits { said.lead(Dot::NeedsYou.row(cx)) } else { said })
                }
                Err(line) => line,
            },
            Section::Outputs => match read(&self.outputs, blank) {
                Ok(_) => {
                    let newest = self.files().next();
                    let count = self.file_count();
                    (newest.is_some() || count.is_some_and(|count| count > 0) || count.is_none() && self.more_files())
                        .then(|| blank().words(newest.map(|file| file.name.clone()).unwrap_or_default(), Voice::Quiet).count(count))
                }
                Err(line) => line,
            },
            Section::Pictures => match read(&self.outputs, blank) {
                _ if self.output_pictures.is_some() || self.outputs.now().is_some() => self.pictures().next().map(|newest| {
                    let age = newest.updated.map(|at| crate::time::relative(at * 1000., now, crate::time::Direction::Past).words).filter(|age| !age.is_empty());
                    blank().words(age.map(|age| format!("newest {age}")).unwrap_or_default(), Voice::Quiet).count(self.picture_count())
                }),
                // (Files says it for both: they're one list.)
                Err(_) if self.shows(Section::Outputs, cx) => None,
                Err(line) => line,
                Ok(_) => None,
            },
            Section::SideChats => match read(&self.side, blank) {
                Ok(side) => side.sides.first().map(|newest| blank().words(newest.title.clone(), Voice::Quiet).count(Some(side.sides.len()))),
                Err(line) => line,
            },
            Section::Context => None,
        }
    }

    /// `line` as its box words it, for the room there is.
    fn said(&self, line: SummaryLine, said: &SectionLine) -> SummaryLine {
        let roomy = self.is_roomy();
        said.words.iter().fold(line.count(Some(said.count)), |line, piece| {
            let voice = if piece.attention { Voice::Attention } else if piece.failed { Voice::Failed } else { Voice::Quiet };
            line.words(piece.fitting(roomy).to_owned(), voice)
        })
    }

    /// What a line opens, where it has something to open.
    fn opening(&self, section: Section, line: SummaryLine, bars: &WorkBars, cx: &Context<Self>) -> SummaryLine {
        let line = line.pointed(self.is_posed(&format!("activity-{}", section.id())));
        match section {
            Section::Sessions => line.action(self.stop_all(bars, cx)).on_click(cx.listener(move |this, _, window, cx| this.open_list(section, window, cx))),
            Section::Subagents => line.on_click(cx.listener(|this, _, window, cx| this.open_in_panel(crate::panel::Arrival::Subagents(None), window, cx))),
            _ => line.on_click(cx.listener(move |this, _, window, cx| this.open_list(section, window, cx))),
        }
    }

    pub(super) fn is_posed(&self, row: &str) -> bool {
        self.posed.as_deref() == Some(row)
    }

    /// The card: its lines, the context, and the foot.
    pub(super) fn lines(&self, bars: &WorkBars, cx: &Context<Self>) -> AnyElement {
        if bars.background_failed && !bars.background_known {
            return div()
                .child(kuvo_ui::CouldntLoad::new("activity-failed", "Couldn’t read what’s going on.").then("It shows again once its computer answers.").dense())
                .child(self.foot(bars, cx))
                .into_any_element();
        }
        let sections = Section::ALL.into_iter().filter(|section| *section != Section::Context && self.held.has(*section) && self.shows(*section, cx)).map(|section| {
            let line = match self.line(section, bars, cx) {
                Some(line) => self.opening(section, line, bars, cx),
                // (It had something when the card was opened: its line stays, so nothing moves.)
                None => SummaryLine::new(format!("activity-{}", section.id()), section.title()).words(nothing(section), Voice::Quiet),
            };
            let under = match section {
                Section::Sessions => self.session_rows(bars, cx),
                Section::Pictures => self.picture_row(cx),
                _ => None,
            };
            div().w_full().min_w_0().flex_none().flex().flex_col().child(line).children(under).into_any_element()
        }).collect::<Vec<_>>();
        let nothing = sections.is_empty().then(|| {
            div().debug_selector(|| "activity-empty".into()).px(ROW_SIDE).py(space::S2).text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted)
                .child("Nothing yet. What it starts and what it makes will show here.")
        });
        let context = self.context_row(bars, cx).filter(|_| self.held.has(Section::Context) && self.shows(Section::Context, cx));
        div()
            .debug_selector(|| "activity-lines".into())
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .children(nothing)
            .children(sections)
            .children(self.failure(bars))
            .children(context.map(|context| {
                div().flex_none().child(kuvo_ui::Divider::popover().selector("activity-divider").my(space::S1)).child(context)
            }))
            .child(self.foot(bars, cx))
            .into_any_element()
    }

    /// What was asked and didn't go.
    pub(super) fn failure(&self, bars: &WorkBars) -> Option<AnyElement> {
        bars.failure.clone().map(|why| div().px(ROW_SIDE).py(space::S1).child(kuvo_ui::Notice::said("work-bars-failure", kuvo_ui::Tone::Warning, why)).into_any_element())
    }

    /// Stops every session at work of a bot's; none where there's none to stop.
    pub(super) fn stop_all(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<Button> {
        let any = bars.active_rows.iter().any(|row| row.standing() != Standing::Away);
        (bars.bot.is_some() && any).then(|| {
            Button::new("activity-stop-all", "Stop All").ghost().quiet().size(ButtonSize::Small).loading(bars.stopping_all).on_click(cx.listener(|this, _, _, cx| {
                cx.stop_propagation();
                this.activity.update(cx, |bars, cx| bars.stop_all(cx)).ok();
            }))
        })
    }

    /// The sessions the card holds under their line.
    fn session_rows(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<gpui::Div> {
        let rows: Vec<_> = self.held.rows().iter().filter_map(|id| self.held_rows.get(id)).map(|row| {
            let ended = match row.state {
                WorkState::Failed => "failed",
                WorkState::Stopped => "stopped",
                WorkState::Finished => "finished",
                _ => "ended",
            };
            self.session_entry(bars, row, Some(ended.to_owned()), cx)
        }).collect();
        (!rows.is_empty()).then(|| div().w_full().min_w_0().pb(space::S1).flex().flex_col().children(rows))
    }

    /// A session's row, opening its conversation (on its computer): how long it has been at work,
    /// that it failed or that its computer is away, and `ended` for one that ended. Its stop takes
    /// that place while you point at it.
    pub(super) fn session_entry(&self, bars: &WorkBars, session: &SessionRow, ended: Option<String>, cx: &Context<Self>) -> SummaryEntry {
        let id = session.id.clone();
        let selector = format!("activity-session-{id}");
        let (value, voice) = match session.standing() {
            Standing::Waiting => (session.short.clone(), Voice::Attention),
            Standing::Failed => (Some("failed".to_owned()), Voice::Failed),
            Standing::Working => (session.short.clone(), Voice::Quiet),
            Standing::Away => (Some("away".to_owned()), Voice::Quiet),
            Standing::Ended => (ended, Voice::Quiet),
        };
        // (One on another computer is stopped there.)
        let stops = matches!(session.standing(), Standing::Waiting | Standing::Working) && session.computer.is_none();
        let stop = stops.then(|| {
            let stop = id.clone();
            Button::icon_only(SharedString::from(format!("activity-stop-{id}")), IconName::Stop, "Stop session").ghost().quiet()
                .size(ButtonSize::Small).disabled(bars.stopping_all || bars.stopping.contains(&id))
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.activity.update(cx, |bars, cx| bars.stop_session(&stop, cx)).ok();
                }))
        });
        let computer = session.computer.clone();
        SummaryEntry::new(selector.clone(), session.title.clone())
            .lead(Some(self.avatar(bars, session, cx)))
            .value(value, voice)
            .dot((session.standing() == Standing::Waiting).then(|| Dot::NeedsYou.color(cx)))
            .action(stop)
            .ended(session.standing() == Standing::Ended)
            .away(session.standing() == Standing::Away)
            .pointed(self.is_posed(&selector))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.activity.update(cx, |bars, cx| bars.open(&id, computer.as_deref(), window, cx)).ok();
            }))
    }

    /// A session's mark: its bot's face, else its provider's or coding agent's mark as its box
    /// says it; nothing where the box says none.
    fn avatar(&self, bars: &WorkBars, session: &SessionRow, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        let bot = bars.bot_look.as_ref().and_then(|lookup| lookup(&session.id, cx));
        let (label, face) = if let Some((id, look)) = bot {
            (format!("bot-{id}"), Some(crate::bot_face::still_avatar(&id, &look, kuvo_ui::bot::State::Idle, px(16.))))
        } else if let Some((service, path, color)) = session.provider.as_deref().and_then(session_mark) {
            (service.to_owned(), Some(Mark::new(path).size(px(16.)).color(color.unwrap_or(c.text)).into_any_element()))
        } else {
            ("none".into(), None)
        };
        let selector = format!("activity-row-avatar-{}-{label}", session.id);
        div().debug_selector(move || selector).flex().flex_none().items_center().justify_center().children(face).into_any_element()
    }

    /// The latest pictures in one row, each opening the image viewer among all of them.
    fn picture_row(&self, cx: &Context<Self>) -> Option<gpui::Div> {
        let held = self.held.pictures();
        let pictures: Vec<&Artifact> = held.iter().filter_map(|id| self.pictures().find(|picture| picture.id == *id)).collect();
        (!pictures.is_empty()).then(|| self.picture_tiles(&pictures, cx).debug_selector(|| "activity-media-strip".into()).px(ROW_SIDE).pt(space::S0_5).pb(space::S2))
    }

    /// Pictures side by side, as wide as three of them make the row whatever their number.
    pub(super) fn picture_tiles(&self, pictures: &[&Artifact], cx: &Context<Self>) -> gpui::Div {
        let c = &cx.theme().colors;
        div().w_full().min_w_0().flex_none().flex().gap(PICTURE_GAP).children(pictures.iter().map(|picture| {
            let (selector, name, clicked) = (format!("activity-output-{}", picture.id), picture.name.clone(), (*picture).clone());
            let image = match self.thumbnails.get(&picture.id).and_then(|(_, image)| image.clone()) {
                Some(image) => kuvo_ui::picture(image, cx).size_full().rounded(radius::SMALL - px(1.)).object_fit(gpui::ObjectFit::Cover).into_any_element(),
                None => div().size_full().bg(c.sunken).flex().items_center().justify_center()
                    .child(Icon::new(IconName::Image).size(IconSize::Nav).color(c.icon)).into_any_element(),
            };
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .flex_1()
                .min_w_0()
                .h(PICTURE)
                .rounded(radius::SMALL)
                .overflow_hidden()
                .border_1()
                .border_color(c.border)
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|d| d.border_color(c.accent))
                .tooltip(move |_, cx| Tooltip::new(name.clone()).build(cx))
                .child(image)
                .on_click(cx.listener(move |this, _, window, cx| this.open_output(&clicked, window, cx)))
        })).children((pictures.len()..PICTURES).map(|_| div().flex_1().min_w_0()))
    }

    /// How full the conversation is, with the point it's summarized at on its bar, moved there by
    /// its handle where its box lets it be.
    fn context_row(&self, bars: &WorkBars, cx: &Context<Self>) -> Option<AnyElement> {
        use kuvo_ui::limits::{Change, Pause, Reading, UsageTrack};
        let size = bars.context;
        let control = bars.summarize.as_ref().map(|(_, control)| control);
        if size.is_none() && control.is_none() {
            return None;
        }
        let window = size.and_then(|size| size.window).filter(|window| *window > 0);
        // (Where it can be set, what's set is the control's to say: a reading's own may be from before.)
        let set = match control {
            Some(control) => control.effective,
            None => size.and_then(|size| size.summarize_at),
        };
        let near = size.zip(set).is_some_and(|(size, set)| context_near(&ContextSize { summarize_at: Some(set), ..size }));
        // (Moved by its handle only where there's room for a point: from 50k, by 5k.)
        let movable = control.filter(|control| control.can && set.is_some()).zip(window.filter(|window| *window >= 50_000)).and_then(|(control, window)| {
            let max = control.max_tokens.unwrap_or(window).min(window) / 1000;
            (max >= 50).then_some((control, window, max))
        });
        let share = |at: u64| window.map(|window| at as f32 / window as f32);
        let at = bars.drag_summary.or(set);
        let pause = match movable.filter(|_| !bars.saving_summary) {
            Some((_, window, max)) => {
                let activity = self.activity.clone();
                let snap = move |x: f32| (((x * window as f32 / 5000.).round() as u64) * 5).clamp(50, max);
                let limit = set.unwrap_or_default();
                let words = format!("summarize at {}", short_tokens(at.unwrap_or_default()));
                Some(Pause::new(at.and_then(share), bars.drag_summary.is_some(), move |event, _, cx| {
                    activity.update(cx, |bars, cx| {
                        bars.drag_summary = match event {
                            Change::Preview(x) => Some(snap(x) * 1000),
                            Change::Commit(x) => {
                                if snap(x) * 1000 != limit { bars.save_summary(snap(x).to_string(), cx); }
                                None
                            }
                            Change::Cancel => None,
                        };
                        cx.notify();
                    }).ok();
                }).says("drag to change", words).step(5000. / window as f32))
            }
            None => at.and_then(share).filter(|at| *at < 1.).map(Pause::still),
        };
        let words = match at {
            _ if near => "summarizes soon".to_owned(),
            Some(at) if self.is_roomy() => format!("summarizes at {}", short_tokens(at)),
            Some(at) => format!("limit {}", short_tokens(at)),
            None => String::new(),
        };
        let track = UsageTrack::new("activity-context", Section::Context.title(), size.and_then(|size| share(size.used)), if near { Reading::Near } else { Reading::Plain })
            .words(words)
            .pause(pause)
            .pointed(self.is_posed("activity-context"));
        let track = match size {
            Some(size) => track.figure(context_words(&size)),
            None => track,
        };
        let follows = movable.is_some_and(|(control, ..)| control.can_follow);
        let reset = self.activity.clone();
        let track = div().id("activity-context-row").w_full().min_w_0().child(track).when(follows, |d| {
            d.on_mouse_down(gpui::MouseButton::Right, move |_, _, cx| {
                reset.update(cx, |bars, cx| bars.save_summary(String::new(), cx)).ok();
                cx.stop_propagation();
            })
            .tooltip(|_, cx| Tooltip::new("Right-click to follow Settings").build(cx))
        });
        // (Where its handle can't move it, its box's own control says and changes it.)
        let row = control.filter(|_| movable.is_none()).map(|control| self.summarize_row(bars, control, near, cx));
        Some(div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(track)
            .children(row)
            .children(bars.summarize_failure.clone().map(|why| div().px(ROW_SIDE).pb(space::S1).child(kuvo_ui::Notice::said("activity-summarize-failure", kuvo_ui::Tone::Error, why))))
            .into_any_element())
    }

    fn summarize_row(&self, bars: &WorkBars, control: &Summarize, near: bool, cx: &Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let row = div().h(px(28.)).px(ROW_SIDE).flex().items_center()
            .when(near, |d| d.debug_selector(|| "activity-context-near".into()))
            .text_ui(TypeSize::Caption)
            .text_color(if near { c.warning_text } else { c.text_muted });
        let busy = bars.saving_summary;
        if let Some((field, _)) = &bars.summary_edit {
            let typed = field.read(cx).text().trim();
            let input = kuvo_ui::TextInput::new(field).width(px(76.)).min_height(px(26.))
                .when(!typed.is_empty() && !typed.to_ascii_lowercase().ends_with(&control.suffix), |input| input.unit(control.suffix.clone())).error_shown_elsewhere();
            return row.gap(space::S2)
                .child(control.label.clone())
                .child(div().flex_1())
                .child(input)
                .child(Button::new("summary-save", "Save").size(ButtonSize::Small).disabled(busy || !control.can)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity.update(cx, |bars, cx| {
                            if let Some((field, _)) = &bars.summary_edit {
                                bars.save_summary(field.read(cx).text().to_owned(), cx);
                            }
                        }).ok();
                    })))
                .into_any_element();
        }
        let action = |id: &'static str, label: &'static str| Button::new(id, label).ghost().quiet().size(ButtonSize::Small).disabled(busy);
        let selector = format!("summary-{}", control.line);
        row.child(div().debug_selector(move || selector).flex_1().min_w_0().truncate().child(control.line.clone()))
            .when(control.can, |row| row.child(div().mr(-space::S2).flex_none().flex()
                .when(control.can_follow, |d| d.child(action("summary-reset", "Reset").tooltip(control.follow_title.clone())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.activity.update(cx, |bars, cx| bars.save_summary(String::new(), cx)).ok();
                    }))))
                .child(action("summary-change", "Change").on_click(cx.listener(|this, _, window, cx| {
                    this.activity.update(cx, |bars, cx| bars.edit_summary(window, cx)).ok();
                })))))
            .into_any_element()
    }

    /// Which computers can't be reached, and Customize.
    fn foot(&self, bars: &WorkBars, cx: &Context<Self>) -> gpui::Div {
        let c = &cx.theme().colors;
        let away = bars.activity().and_then(|activity| activity.away_words.clone());
        // (What it says is what was heard last, which may have changed since.)
        let words = if bars.background_failed && bars.background_known { Some("Can’t be reached, as last heard".to_owned()) } else { away };
        div()
            .debug_selector(|| "activity-foot".into())
            .flex_none()
            .w_full()
            .min_w_0()
            .h(px(32.))
            .pl(ROW_SIDE)
            .flex()
            .items_center()
            .gap(space::S2)
            .text_ui(TypeSize::Caption)
            .text_color(c.text_muted)
            .child(div().flex_1().min_w_0().truncate().children(words.map(|words| {
                let selector = format!("activity-away-{words}");
                div().debug_selector(move || selector).truncate().child(words)
            })))
            .child(Button::new("activity-customize", "Customize").icon(IconName::Sliders).ghost().quiet().size(ButtonSize::Small).label_size(TypeSize::Caption)
                .on_click(cx.listener(|this, _, window, cx| this.open_customize(window, cx))))
    }
}

/// What a line says once what it had is gone, while the card stays open.
fn nothing(section: Section) -> &'static str {
    match section {
        Section::Sessions => "none at work",
        Section::Processes => "none running",
        Section::WakeUps => "none planned",
        _ => "none",
    }
}

/// The marks of the agents at work among them, else of those done, each once.
fn subagent_marks(list: &Subagents, cx: &App) -> gpui::Div {
    let c = &cx.theme().colors;
    let providers: Vec<_> = if list.active.is_empty() {
        list.done.iter().map(|row| row.provider.as_deref()).collect()
    } else {
        list.active.iter().map(|row| row.provider.as_deref()).collect()
    };
    let mut seen = HashSet::new();
    let marks = providers.into_iter().map(|provider| provider.and_then(session_mark))
        .filter(|mark| seen.insert(mark.map(|mark| mark.0))).take(SUBAGENT_MARKS).map(|mark| match mark {
            Some((service, path, color)) => (format!("activity-subagents-mark-{service}"), Some(Mark::new(path).color(color.unwrap_or(c.text)))),
            None => ("activity-subagents-mark-unknown".to_owned(), None),
        });
    kuvo_ui::limits::provider_stack(marks, cx)
}

/// "412k of 1M", or "412k used" where its box doesn't know the model's window.
fn context_words(context: &ContextSize) -> String {
    match context.window {
        Some(window) => format!("{} of {}", short_tokens(context.used), short_tokens(window)),
        None => format!("{} used", short_tokens(context.used)),
    }
}

/// Near (or past) where it's summarized by itself.
pub(crate) fn context_near(context: &ContextSize) -> bool {
    context.summarize_at.is_some_and(|at| context.used as f64 >= at as f64 * NEAR_SUMMARY)
}
