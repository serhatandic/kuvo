//! The project's question belongs to its folder, not to a particular turn. It shares the
//! conversation's place, focus, folding, scrolling and actions with the agent's questions.
use super::*;
use kuvo_box::{follow::Followed, project_starts::Project};
use kuvo_ui::{AskFrame, Said, Tone};

#[derive(Default)]
pub(super) struct Start {
    folder: Option<String>,
    review: bool,
    watch: Option<Task<()>>,
    seen: Option<Project>,
    sending: Option<bool>,
    failed: Option<(bool, rest::Failed)>,
    changed: bool,
    notice: Option<(Tone, String)>,
    clear: Option<Task<()>>,
    unread: Option<String>,
}

impl AskCard {
    pub(crate) fn project_folder(&self) -> Option<&str> {
        self.project.folder.as_deref()
    }

    /// A review also owns the interval between a refused click and the new first line.
    pub(crate) fn reviewing_project(&self) -> bool {
        self.project.review
    }

    /// The task owns the topic. Hiding the conversation or changing its folder drops both.
    pub fn follow_project(&mut self, folder: Option<String>, review: bool, cx: &mut Context<Self>) {
        self.project = Start { folder, review, ..Default::default() };
        self.refresh_project(cx);
        self.watch_project(cx);
    }

    pub(crate) fn set_project_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if !visible {
            self.project.watch = None;
        } else if self.project.watch.is_none() {
            self.watch_project(cx);
        }
    }

    fn watch_project(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.project_folder() else { return };
        let stream = self.client.follow_project_starts(folder, &self.session);
        self.project.watch = Some(cx.spawn(async move |this, cx| {
            while let Ok(line) = stream.updates().recv().await {
                if this
                    .update(cx, |this, cx| match line {
                        Followed::Now(now) => this.take_project(now, cx),
                        Followed::Failed(error) => {
                            // Older computers have neither the stream nor a question.
                            let older = error.refusal().is_some_and(|refusal| refusal.status == 404 || refusal.no_way_there());
                            if older && !this.project.review && this.project.seen.is_none() {
                                return;
                            }
                            this.project.unread = Some(format!("Couldn’t check this project. {error}"));
                            this.refresh_project(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub fn take_project(&mut self, now: Project, cx: &mut Context<Self>) {
        if self.project.seen.as_ref() == Some(&now) && self.project.unread.is_none() && self.project.sending.is_none() {
            return;
        }
        let before = self.project.seen.replace(now.clone());
        self.project.failed = None;
        self.project.unread = now.unread.as_ref().map(|_| "Couldn’t read your answers for this project.".into());
        let ours = self.project.sending.take().is_some();
        if now.asks {
            self.project.notice = None;
            self.project.changed |= before.as_ref().is_some_and(|was| (was.asks || self.project.review) && was.entries != now.entries);
        } else if self.project.unread.is_none()
            && (before.as_ref().is_some_and(|was| was.asks || self.project.review)
                || self.project.changed
                || self.project.review && now.entries.is_empty())
        {
            self.project.review = false;
            self.settled_project(&now, ours, cx);
        }
        self.refresh_project(cx);
    }

    fn settled_project(&mut self, now: &Project, ours: bool, cx: &mut Context<Self>) {
        let Some(words) = now.receipt(ours, std::mem::take(&mut self.project.changed)) else { return };
        self.project.notice = Some((Tone::Info, words));
        self.project.clear = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_secs(6)).await;
            this.update(cx, |this, cx| {
                this.project.notice = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn project_ask(&self) -> Option<Ask> {
        let now = self.project.seen.as_ref()?;
        if (!now.asks && !self.project.review) || now.entries.is_empty() {
            return None;
        }
        let title = now.question();
        let folder = self.project_folder().unwrap_or(&now.folder);
        let file = &now.entries[0].file;
        let location = if now.entries.len() == 1 && folder == now.folder && !file.starts_with("..") && !file.starts_with('/') {
            format!("{}/{}", folder.trim_end_matches('/'), file)
        } else {
            folder.to_owned()
        };
        let count = now.count().map(|count| format!(" · {count}")).unwrap_or_default();
        let line = Some(format!("{}{count} · {location}", self.computer.as_deref().unwrap_or("This computer")));
        let mut hash = Sha256::new();
        hash.update(folder);
        for entry in &now.entries {
            hash.update(&entry.digest);
        }
        let id = format!("project-{:x}", hash.finalize());
        let shown = Shown { title, line, about: "folder".into(), waits: false, ..Default::default() };
        Some(Ask::Project { id, shown: Box::new(shown) })
    }

    pub(super) fn refresh_project(&mut self, cx: &mut Context<Self>) {
        let was = self.place.shown().map(str::to_owned);
        let known = self.asks.iter().map(|ask| ask.id().to_owned()).collect();
        self.asks.retain(|ask| !matches!(ask, Ask::Project { .. }));
        if let Some(ask) = self.project_ask() {
            self.asks.push(ask);
            self.as_told = false;
        }
        self.place.update(self.asks.iter().map(|ask| ask.id().to_owned()).collect());
        self.arrived(&known, cx);
        if was.as_deref() != self.place.shown() {
            self.reset(cx);
            if was.is_some() {
                self.follows(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn retry_read(&mut self, cx: &mut Context<Self>) {
        self.project.unread = None;
        self.project.seen = None;
        self.refresh_project(cx);
        self.watch_project(cx);
    }

    pub fn project_notice(card: &Entity<Self>, cx: &App) -> Option<Said> {
        let this = card.read(cx);
        if let Some(why) = &this.project.unread {
            if matches!(this.shown(), Some(Ask::Project { .. })) {
                return None;
            }
            let card = card.clone();
            return Some(
                Said::new("project-read", Tone::Warning, why.clone()).trailing(
                    this.button("project-try", "Try Again")
                        .outlined()
                        .on_click(move |_, _, cx| card.update(cx, |this, cx| this.retry_read(cx))),
                ),
            );
        }
        this.project.notice.clone().map(|(tone, words)| Said::new("project-settled", tone, words))
    }

    fn answer_project(&mut self, allow: bool, presentation: usize, cx: &mut Context<Self>) {
        if self.still()
            || self.project.sending.is_some()
            || self.project.unread.is_some()
            || !matches!(self.shown(), Some(Ask::Project { .. }))
            || self.presentation != presentation
        {
            return;
        }
        let (Some(folder), Some(now)) = (self.project.folder.clone(), self.project.seen.clone()) else { return };
        self.project.sending = Some(allow);
        self.project.failed = None;
        self.project.changed = false;
        self.refocus = true;
        let client = self.client.clone();
        let seen = now.clone();
        let sent = cx.background_executor().spawn(async move { client.answer_project(&folder, &seen, allow) });
        self.tasks.retain(|task| !task.is_ready());
        self.tasks.push(cx.spawn(async move |this, cx| {
            let result = sent.await;
            this.update(cx, |this, cx| {
                // The stream may already have moved on, including an answer in another session.
                if this.project.sending != Some(allow) || this.project.seen.as_ref() != Some(&now) {
                    return;
                }
                match result {
                    Ok(project) => {
                        this.take_project(project, cx);
                        this.project.sending = None;
                    }
                    Err(error) if error.status() == Some(409) => {
                        this.project.sending = None;
                        this.project.changed = true;
                        this.retry_read(cx);
                    }
                    Err(error) => {
                        this.project.sending = None;
                        this.project.failed = Some((allow, this.unanswered_for(&error)));
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Reading a long list from the keyboard keeps the answers and the composer in place.
    pub(super) fn scroll_project(&self, key: &str) -> bool {
        if !matches!(self.shown(), Some(Ask::Project { .. })) {
            return false;
        }
        let y = self.scroll.offset().y;
        let page = self.scroll.bounds().size.height;
        let end = -self.scroll.max_offset().y;
        let to = match key {
            "down" => y - space::S8,
            "up" => y + space::S8,
            "pagedown" => y - page,
            "pageup" => y + page,
            "home" => px(0.),
            "end" => end,
            _ => return false,
        };
        self.scroll.set_offset(gpui::point(px(0.), to.clamp(end, px(0.))));
        true
    }

    pub(super) fn project_frame(&self, window: &Window, cx: &mut Context<Self>) -> AskFrame {
        let mut frame = self.frame(&self.says(), window, cx);
        let Some(now) = &self.project.seen else { return frame };
        let c = cx.theme().colors.clone();
        if let Some(warning) = now.mixed_warning() {
            frame = frame.part(warning);
        }
        let changed = now.entries.iter().any(|e| e.new);
        let mut entries: Vec<_> = now.entries.iter().collect();
        entries.sort_by_key(|e| !e.new);
        for entry in entries {
            let mut tag = entry.label();
            let exact = entry.what.clone();
            if changed {
                tag = format!("{} · {tag}", if entry.new { "New" } else { "Also included" });
            }
            let tag = div().max_w(gpui::relative(0.45)).text_ui(TypeSize::Small).text_color(c.text_muted).child(tag);
            let code = div().min_w_0().flex_1().text_mono(TypeSize::Small).child(entry.what.clone());
            frame = frame.part(
                div()
                    .id(SharedString::from(format!("project-{}", entry.digest)))
                    .flex()
                    .items_start()
                    .gap(space::S2)
                    .child(tag)
                    .child(code)
                    .when(exact.len() > 48, |d| d.tooltip(move |_, cx| kuvo_ui::menu::Tooltip::new(exact.clone()).build(cx))),
            );
        }
        frame = frame.part(now.note());
        for warning in now.exceptions() {
            frame = frame.part(warning);
        }
        let (mut frame, trouble) = self.with_trouble(frame);
        let state = &self.project;
        if !trouble {
            if let Some(reason) = &state.unread {
                return frame.failed(reason.clone(), None::<String>).action(
                    self.button("project-read-again", "Try Again").outlined().on_click(cx.listener(|this, _, _, cx| this.retry_read(cx))),
                );
            } else if let Some((_, failed)) = &state.failed {
                frame = frame.failed(failed.words.clone(), failed.technical.clone());
            } else if state.changed {
                frame = frame.said(Some(Tone::Warning), "The project changed. Check what’s here now before you answer.");
            } else if state.sending.is_some() {
                frame = frame.working("Saving…");
            }
        }
        for (allow, id, words) in [(false, "project-off", "Keep Off"), (true, "project-allow", "Allow")] {
            let retry = state.failed.as_ref().is_some_and(|(last, _)| *last == allow);
            let button = self.button(id, if retry { "Try Again" } else { words });
            let button = if allow { button.primary() } else { button.ghost() };
            let presentation = self.presentation;
            frame = frame.action(
                button
                    .disabled(self.still() || state.sending.is_some())
                    .on_click(cx.listener(move |this, _, _, cx| this.answer_project(allow, presentation, cx))),
            );
        }
        frame
    }
}

#[cfg(feature = "stand-in")]
impl AskCard {
    pub fn review_sample(&mut self, project: Project, cx: &mut Context<Self>) {
        self.project.review = true;
        self.project.folder = Some(project.folder.clone());
        self.computer = Some("This Mac".into());
        self.take_project(project, cx);
    }

    /// Moments too short to capture reliably by racing a reply in the screenshot tool.
    pub fn project_moment(&mut self, scene: &str, cx: &mut Context<Self>) {
        match scene {
            "sending" => self.project.sending = Some(true),
            "refused" => self.project.changed = true,
            "failed" => self.project.failed = Some((true, "Couldn’t save your answer.".to_owned().into())),
            "unread" => self.project.unread = Some("Couldn’t read your answers for this project.".into()),
            "nine-end" | "narrow-end" => self.scroll.scroll_to_bottom(),
            _ => {}
        }
        cx.notify();
    }
}
