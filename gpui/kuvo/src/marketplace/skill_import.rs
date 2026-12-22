//! Import skills from the other coding agents installed on this computer.
//! The box reads their folders and copies the chosen skills into Kuvo's library; this view
//! only shows what it found, what is picked, and where a name clash needs a choice.

use super::*;
use kuvo_box::marketplace::{ImportAgent, ImportCopied, ImportFailed, ImportPick, ImportResult, ImportSkipped, ImportSkill, ImportState, SkillImport};
use kuvo_ui::{Modal, ModalWidth, Segment, Segmented, icon::Mark, small::Checkbox};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    Checking,
    Failed,
    Empty,
    Pick,
    Review,
    Copying,
    Receipt,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    KeepBoth,
    Skip,
}

type Key = (String, String);

pub(super) struct ImportDialog {
    step: Step,
    agents: Vec<ImportAgent>,
    open: Option<String>,
    picked: HashSet<Key>,
    choices: HashMap<Key, Choice>,
    failed: Option<String>,
    copied: Vec<ImportCopied>,
    skipped: Vec<ImportSkipped>,
    not_copied: Vec<ImportFailed>,
    not_tried: Vec<ImportSkipped>,
}

impl ImportDialog {
    pub(super) fn checking() -> Self {
        Self {
            step: Step::Checking,
            agents: Vec::new(),
            open: None,
            picked: HashSet::new(),
            choices: HashMap::new(),
            failed: None,
            copied: Vec::new(),
            skipped: Vec::new(),
            not_copied: Vec::new(),
            not_tried: Vec::new(),
        }
    }

    fn find_skill(&self, agent: &str, skill: &str) -> Option<(&ImportAgent, &ImportSkill)> {
        let source = self.agents.iter().find(|source| source.id == agent)?;
        let item = source.skills.iter().find(|item| item.id == skill)?;
        Some((source, item))
    }

    fn conflicts(&self) -> Vec<(&ImportAgent, &ImportSkill)> {
        let mut found = Vec::new();
        for (agent, skill) in &self.picked {
            if let Some((source, item)) = self.find_skill(agent, skill)
                && item.clash
            {
                found.push((source, item));
            }
        }
        found.sort_by(|a, b| a.0.id.cmp(&b.0.id).then_with(|| a.1.name.cmp(&b.1.name)));
        found
    }

    fn picked_count(&self) -> usize {
        self.picked.len()
    }

    fn skipped_count(&self) -> usize {
        self.choices.values().filter(|choice| **choice == Choice::Skip).count()
    }

    fn pending(&self) -> bool {
        self.conflicts().iter().any(|(source, skill)| !self.choices.contains_key(&(source.id.clone(), skill.id.clone())))
    }

    fn ordered_picks(&self) -> Vec<ImportPick> {
        let mut picks = Vec::new();
        for source in &self.agents {
            for skill in &source.skills {
                let key = (source.id.clone(), skill.id.clone());
                if !self.picked.contains(&key) {
                    continue;
                }
                let choice = self.choices.get(&key).map(|choice| match choice {
                    Choice::KeepBoth => "keepBoth".to_owned(),
                    Choice::Skip => "skip".to_owned(),
                });
                picks.push(ImportPick { agent: source.id.clone(), skill: skill.id.clone(), choice });
            }
        }
        picks
    }

    fn resolution(&self, key: Key, alternative: &str, cx: &Context<MarketplaceView>) -> impl IntoElement + use<> {
        let selected = self.choices.get(&key).copied();
        let keep_key = key.clone();
        let skip_key = key.clone();
        let segment = |id: String, label: &'static str, choice: Choice, key: Key, cx: &Context<MarketplaceView>| {
            Segment::new(label)
                .id(SharedString::from(id))
                .selected(selected == Some(choice))
                .on_click(edit(cx, move |dialog| {
                    dialog.choices.insert(key.clone(), choice);
                }))
        };
        div()
            .flex()
            .flex_col()
            .gap(space::S2)
            .child(caption(format!("Keep both to add {alternative}."), cx))
            .child(
                div().flex().child(
                    Segmented::new(format!("resolve-{}-{}", key.0, key.1))
                        .small()
                        .segment(segment(
                            format!("resolve-{}-{}-keep", key.0, key.1),
                            "Keep Both",
                            Choice::KeepBoth,
                            keep_key,
                            cx,
                        ))
                        .segment(segment(
                            format!("resolve-{}-{}-skip", key.0, key.1),
                            "Skip",
                            Choice::Skip,
                            skip_key,
                            cx,
                        )),
                ),
            )
    }

    fn skills(&self, source: &ImportAgent, cx: &Context<MarketplaceView>) -> AnyElement {
        let mut rows: Vec<AnyElement> = Vec::new();
        for skill in &source.skills {
            let key: Key = (source.id.clone(), skill.id.clone());
            let id = SharedString::from(format!("pick-{}-{}", key.0, skill.id));
            let checked = self.picked.contains(&key);
            let toggle_key = key.clone();
            let check = Checkbox::new(id, checked).label(skill.name.clone()).on_change(cx.processor(move |view, on: bool, _, cx| {
                if let Some(dialog) = &mut view.import {
                    if on {
                        dialog.picked.insert(toggle_key.clone());
                    } else {
                        dialog.picked.remove(&toggle_key);
                        dialog.choices.remove(&toggle_key);
                    }
                    cx.notify();
                }
            }));
            let status = if skill.clash {
                Some("Name taken")
            } else if skill.synced {
                Some("Synced")
            } else {
                None
            };
            rows.push(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(space::S1)
                    .py(space::S2)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::S3)
                            .child(div().min_w_0().child(check))
                            .when_some(status, |row, label| row.child(div().flex_none().child(caption(label, cx)))),
                    )
                    .into_any_element(),
            );
        }
        for blocked in &source.blocked {
            let id = SharedString::from(format!("pick-{}-{}", source.id, blocked.name));
            let check = Checkbox::new(id, false).label(blocked.name.clone()).disabled(true);
            let selector = format!("import-reason-{}-{}", source.id, blocked.name);
            rows.push(
                div()
                    .flex()
                    .flex_none()
                    .flex_col()
                    .gap(space::S1)
                    .py(space::S2)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(space::S3)
                            .child(div().min_w_0().child(check))
                            .child(div().debug_selector(move || selector.clone()).flex_none().child(caption(blocked.reason.clone().unwrap_or_else(|| blocked_reason(blocked.state).to_owned()), cx))),
                    )
                    .into_any_element(),
            );
        }
        div().flex().flex_col().flex_none().children(rows).into_any_element()
    }

    fn split(&self, height: gpui::Pixels, cx: &Context<MarketplaceView>) -> AnyElement {
        let mut rail = div().flex().flex_col().gap(space::S1).pr(space::S3).w(space::S10 * 5.).flex_none();
        let mut pane = div().flex_1().min_w_0().pl(space::S5);
        for source in &self.agents {
            let open = self.open.as_deref() == Some(source.id.as_str());
            let empty = source.skills.is_empty() && source.blocked.is_empty();
            let count = self.picked.iter().filter(|key| key.0 == source.id).count();
            let total = source.skills.len() + source.blocked.len();
            let detail = if empty {
                "None".to_owned()
            } else if count > 0 {
                format!("{count}/{total}")
            } else {
                total.to_string()
            };
            let id = source.id.clone();
            let title = source.title.clone();
            let selector = SharedString::from(format!("source-{}", source.id));
            let row = NavRow::new(selector, title)
                .leading(mark(&source.id))
                .selected(open)
                .trailing(caption(detail, cx))
                .disabled(empty)
                .on_click(edit(cx, move |dialog| dialog.open = Some(id.clone())));
            let selector = format!("source-{}", source.id);
            rail = rail.child(div().debug_selector(move || selector.clone()).child(row));
            if open {
                pane = pane.child(
                    div()
                        .id(SharedString::from(format!("skills-{}", source.id)))
                        .h_full()
                        .overflow_y_scroll()
                        .child(self.skills(source, cx)),
                );
            }
        }
        div()
            .flex()
            .flex_none()
            .h((space::S10 * 10.).min(height - space::S10 * 5.))
            .child(rail)
            .child(Divider::vertical().full())
            .child(pane)
            .into_any_element()
    }

    fn review(&self, cx: &Context<MarketplaceView>) -> AnyElement {
        let mut list = div().flex().flex_col().flex_none();
        for (i, (source, skill)) in self.conflicts().into_iter().enumerate() {
            if i != 0 {
                list = list.child(Divider::horizontal());
            }
            let key: Key = (source.id.clone(), skill.id.clone());
            list = list.child(
                ListRow::new(SharedString::from(format!("import-conflict-{i}")), skill.name.clone())
                    .start_slot(mark(&source.id))
                    .title_extra(caption(source.title.clone(), cx))
                    .below(div().pt(space::S1).child(self.resolution(key, skill.alternative.as_deref().unwrap_or(""), cx))),
            );
        }
        list.into_any_element()
    }

    /// The dialog's title, at the step it's at.
    fn title(&self, computer: &str) -> String {
        match self.step {
            Step::Pick => format!("Import skills from {computer}"),
            Step::Review => "Review skill names".to_owned(),
            Step::Checking | Step::Empty | Step::Failed => "Import skills".to_owned(),
            Step::Copying => "Adding skills to Kuvo".to_owned(),
            Step::Receipt => match self.copied.len() {
                0 if !self.not_copied.is_empty() => "No skills were added".to_owned(),
                1 => "1 skill added to Kuvo".to_owned(),
                n => format!("{n} skills added to Kuvo"),
            },
        }
    }

    fn picker(&self, modal: Modal, size: gpui::Size<gpui::Pixels>, cx: &Context<MarketplaceView>) -> Modal {
        let review = self.step == Step::Review;
        let ask = !review && !self.conflicts().is_empty();
        let count = self.picked_count();
        let skipped = self.skipped_count();
        let pending = self.pending();
        let copies = count.saturating_sub(skipped);
        let label = if ask {
            "Review Names".to_owned()
        } else if count == skipped {
            "Add to Kuvo".to_owned()
        } else {
            format!("Add {copies} to Kuvo")
        };
        let disabled = count == 0 || count == skipped || (!ask && pending);
        let primary = Button::new("import-next", label).disabled(disabled).primary().on_click(cx.listener(
            move |view: &mut MarketplaceView, _: &ClickEvent, _, cx| {
                let Some(step) = view.import.as_ref().map(|dialog| dialog.step) else { return };
                if ask {
                    if let Some(dialog) = &mut view.import {
                        dialog.step = Step::Review;
                    }
                    cx.notify();
                } else if step == Step::Review || step == Step::Pick {
                    view.start_import_copy(cx);
                }
            },
        ));
        let (description, body) = if review {
            (
                div()
                    .flex()
                    .flex_col()
                    .child("These names are already in Kuvo. Your existing skills won’t change.")
                    .into_any_element(),
                div()
                    .debug_selector(|| "import-step-review".into())
                    .flex()
                    .flex_col()
                    .child(self.review(cx))
                    .into_any_element(),
            )
        } else {
            (
                div()
                    .flex()
                    .flex_col()
                    .child("All agents can use the copies. The originals stay where they are.")
                    .child("The copies are shared with all your computers.")
                    .into_any_element(),
                div()
                    .debug_selector(|| "import-step-pick".into())
                    .flex()
                    .flex_col()
                    .child(self.split(size.height, cx))
                    .into_any_element(),
            )
        };
        let footer = if skipped > 0 {
            format!("{count} selected, {skipped} skipped")
        } else {
            format!("{count} selected")
        };
        let back = if review {
            Button::new("import-back", "Back").on_click(edit(cx, |dialog| dialog.step = Step::Pick))
        } else {
            close_button("Cancel", cx)
        };
        modal
            .description_element(description)
            .when(!review, |m| m.w((ModalWidth::Wide.pixels() + space::S10 * 4.).min(size.width)))
            .child(body)
            .footer_start(caption(footer, cx))
            .button(back)
            .button(primary)
    }
}

fn blocked_reason(state: ImportState) -> &'static str {
    match state {
        ImportState::Linked => "Linked folder",
        ImportState::TooLarge => "Too large to import",
        ImportState::ContainsLink => "Contains a link",
        ImportState::Unreadable => "Folder can’t be read",
        ImportState::Unknown => "Can’t import",
    }
}

fn caption<T: Into<SharedString>>(text: T, cx: &App) -> impl IntoElement + use<T> {
    div().text_ui(TypeSize::Small).text_color(cx.theme().colors.text_muted).child(text.into())
}

fn mark(service: &str) -> impl IntoElement + use<> {
    div().flex().items_center().children(Mark::of_service(service).map(|mark| mark.size(space::S5)))
}

fn edit<F: Fn(&mut ImportDialog) + 'static>(cx: &Context<MarketplaceView>, change: F) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |view, _, _, cx| {
        if let Some(dialog) = &mut view.import {
            change(dialog);
            cx.notify();
        }
    })
}

fn close_button(label: &'static str, cx: &Context<MarketplaceView>) -> Button {
    Button::new("import-dismiss", label).on_click(cx.listener(|view: &mut MarketplaceView, _, _, cx| view.dismiss_import(cx)))
}

fn receipt(dialog: &ImportDialog, cx: &App) -> AnyElement {
    let mut rows = div().flex().flex_none().flex_col();
    if !dialog.not_copied.is_empty() {
        rows = rows.child(
            div().flex().flex_none().flex_col().gap(space::S2).children(dialog.not_copied.iter().enumerate().map(|(index, failed)| {
                Notice::said(
                    SharedString::from(format!("import-partial-failure-{index}")),
                    Tone::Warning,
                    format!("{} couldn’t be added: {}", failed.name, failed.reason),
                )
                .into_any_element()
            })),
        );
    }
    let mut first = dialog.not_copied.is_empty();
    for (index, entry) in dialog.copied.iter().enumerate() {
        if !first {
            rows = rows.child(Divider::horizontal());
        }
        first = false;
        rows = rows.child(
            ListRow::new(SharedString::from(format!("import-copied-{index}")), entry.name.clone())
                .spacing(RowSpacing::Dense)
                .start_slot(mark(&entry.agent))
                .end_slot(caption(entry.source.clone(), cx)),
        );
    }
    for (index, entry) in dialog.skipped.iter().enumerate() {
        if !first {
            rows = rows.child(Divider::horizontal());
        }
        first = false;
        rows = rows.child(
            ListRow::new(SharedString::from(format!("import-skipped-{index}")), entry.name.clone())
                .spacing(RowSpacing::Dense)
                .muted(true)
                .start_slot(mark(&entry.agent))
                .end_slot(caption("Skipped", cx)),
        );
    }
    for (index, entry) in dialog.not_copied.iter().enumerate() {
        if !first {
            rows = rows.child(Divider::horizontal());
        }
        first = false;
        rows = rows.child(
            ListRow::new(SharedString::from(format!("import-not-copied-{index}")), entry.name.clone())
                .spacing(RowSpacing::Dense)
                .muted(true)
                .start_slot(mark(&entry.agent))
                .end_slot(caption("Not added", cx)),
        );
    }
    for (index, entry) in dialog.not_tried.iter().enumerate() {
        if !first {
            rows = rows.child(Divider::horizontal());
        }
        first = false;
        rows = rows.child(
            ListRow::new(SharedString::from(format!("import-not-tried-{index}")), entry.name.clone())
                .spacing(RowSpacing::Dense)
                .muted(true)
                .start_slot(mark(&entry.agent))
                .end_slot(caption("Not tried", cx)),
        );
    }
    rows.into_any_element()
}

impl MarketplaceView {
    fn import_computer(&self) -> String {
        self.area()
            .and_then(|area| area.here.as_ref())
            .map(|here| here.computer.clone())
            .filter(|name| !name.trim().is_empty())
            .or_else(|| self.computers().into_iter().find(|computer| computer.here).map(|computer| computer.name))
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| if cfg!(target_os = "macos") { "this Mac".into() } else { "this computer".into() })
    }

    pub(super) fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sheet(cx);
        self.section = Section::Skills;
        self.import = Some(ImportDialog::checking());
        self.start_import_scan(cx);
        self.focus_sheet(None, window, cx);
    }

    fn start_import_scan(&mut self, cx: &mut Context<Self>) {
        if let Some(dialog) = &mut self.import {
            dialog.step = Step::Checking;
            dialog.failed = None;
        }
        let client = self.client.clone();
        let read = cx.background_executor().spawn(async move { client.skill_import() });
        self.import_scan = Some(cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| this.import_scanned(result, cx)).ok();
        }));
        cx.notify();
    }

    fn import_scanned(&mut self, result: kuvo_box::Result<SkillImport>, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.import else { return };
        match result {
            Ok(scan) if scan.has_skills() => {
                let open = scan.agents.iter().find(|agent| !agent.skills.is_empty() || !agent.blocked.is_empty()).map(|agent| agent.id.clone());
                dialog.agents = scan.agents;
                dialog.open = open;
                dialog.step = Step::Pick;
                dialog.failed = None;
                dialog.picked.clear();
                dialog.choices.clear();
            }
            Ok(_) => {
                dialog.agents = Vec::new();
                dialog.open = None;
                dialog.step = Step::Empty;
                dialog.failed = None;
            }
            Err(error) => {
                dialog.step = Step::Failed;
                dialog.failed = Some(kuvo_box::accounts::said(&error));
            }
        }
        cx.notify();
    }

    fn start_import_copy(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.import else { return };
        let picks = dialog.ordered_picks();
        if picks.is_empty() {
            return;
        }
        dialog.step = Step::Copying;
        dialog.failed = None;
        let client = self.client.clone();
        let apply = cx.background_executor().spawn(async move { client.import_skills(&picks) });
        self.import_apply = Some(cx.spawn(async move |this, cx| {
            let result = apply.await;
            this.update(cx, |this, cx| this.import_applied(result, cx)).ok();
        }));
        cx.notify();
    }

    fn import_applied(&mut self, result: kuvo_box::Result<ImportResult>, cx: &mut Context<Self>) {
        let mut refresh = false;
        if let Some(dialog) = &mut self.import {
            match result {
                Ok(done) => {
                    dialog.step = Step::Receipt;
                    dialog.copied = done.copied;
                    dialog.skipped = done.skipped;
                    dialog.not_copied = done.failed;
                    dialog.not_tried = done.not_tried;
                    dialog.failed = None;
                    refresh = true;
                }
                Err(error) => {
                    dialog.step = Step::Failed;
                    dialog.failed = Some(kuvo_box::accounts::said(&error));
                }
            }
        }
        if refresh {
            self.read_now(cx);
        }
        cx.notify();
    }

    pub(super) fn dismiss_import(&mut self, cx: &mut Context<Self>) {
        if self.import.as_ref().is_some_and(|dialog| dialog.step == Step::Copying) {
            return;
        }
        self.import = None;
        self.import_scan = None;
        self.import_apply = None;
        cx.notify();
    }

    pub(super) fn import_sheet(&self, viewport: gpui::Size<gpui::Pixels>, cx: &Context<Self>) -> Option<AnyElement> {
        let dialog = self.import.as_ref()?;
        let computer = self.import_computer();
        let padding = space::S6 * 2.;
        let size = gpui::size(viewport.width - padding, viewport.height - padding);
        let busy = dialog.step == Step::Copying;
        let modal = Modal::new("import-skills", dialog.title(&computer))
            .bars()
            .width(ModalWidth::Wide)
            .max_h((space::S10 * 17.).min(size.height))
            .track_focus(&self.sheet_focus)
            .close_beside_buttons()
            .close("import-close", cx.listener(|view: &mut MarketplaceView, _, _, cx| view.dismiss_import(cx)))
            .close_off(busy)
            .on_key_down(cx.listener(move |view: &mut MarketplaceView, event: &KeyDownEvent, _, cx| {
                if !busy && event.keystroke.key == "escape" {
                    view.dismiss_import(cx);
                }
            }));
        let modal = match dialog.step {
            Step::Pick | Step::Review => dialog.picker(modal, size, cx),
            Step::Checking => modal
                .child(
                    div()
                        .debug_selector(|| "import-step-checking".into())
                        .child(kuvo_ui::Empty::new("import-reading", format!("Looking for Skills on {computer}…")).whole().busy(true)),
                )
                .button(close_button("Cancel", cx)),
            Step::Empty => modal
                .child(
                    div()
                        .debug_selector(|| "import-step-empty".into())
                        .child(kuvo_ui::Empty::new("no-skills", format!("No skills found in the agent folders on {computer}."))),
                )
                .button(close_button("Done", cx)),
            Step::Failed => {
                let why = dialog
                    .failed
                    .clone()
                    .unwrap_or_else(|| format!("Kuvo couldn’t read the skills folders on {computer}."));
                modal
                    .child(
                        div().debug_selector(|| "import-step-failed".into()).child(
                            kuvo_ui::CouldntLoad::new("import-failed", why)
                                .on_retry(cx.listener(|view: &mut MarketplaceView, _, _, cx| view.start_import_scan(cx))),
                        ),
                    )
                    .button(close_button("Cancel", cx))
            }
            Step::Copying => {
                let count = dialog.ordered_picks().into_iter().filter(|pick| pick.choice.as_deref() != Some("skip")).count();
                let words = if count == 1 { "Copying 1 skill…".to_owned() } else { format!("Copying {count} skills…") };
                modal.child(
                    div()
                        .debug_selector(|| "import-step-copying".into())
                        .child(kuvo_ui::Empty::new("import-copying", words).whole().busy(true)),
                )
            }
            Step::Receipt => {
                let failed = !dialog.not_copied.is_empty();
                let description = if failed {
                    "The skills already added stay in Kuvo. The originals are unchanged."
                } else {
                    "All agents can use these copies. The originals are unchanged."
                };
                modal
                    .description(description)
                    .child(
                        div()
                            .debug_selector(|| "import-step-receipt".into())
                            .child(receipt(dialog, cx)),
                    )
                    .button(close_button("Done", cx).primary())
            }
        };
        let dismiss = crate::overlay::closing(cx, move |view: &mut Self, _, cx| {
            if !busy {
                view.dismiss_import(cx);
            }
        });
        Some(crate::settings::page::sheet(modal.into_any_element(), dismiss, cx))
    }
}
