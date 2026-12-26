//! From your other agents: the skills other coding agents keep in their own folders on this
//! computer, to tick and add. The box reads the folders and makes the copies; this page lists what
//! it found, says what each would become, and stays where it is once they're added.

use std::collections::HashSet;

use kuvo_box::marketplace::{ImportAgent, ImportPick, ImportResult, ImportSkill, ImportState, SkillImport};
use kuvo_ui::small::Checkbox;
use kuvo_ui::{CouldntLoad, LoadingRows};

use super::home::{Half, added, group, in_columns, row_shape, ruled};
use super::*;

/// A skill's place: its agent and its own id there.
type Key = (String, String);

/// The page, and what's been done on it.
pub(super) struct Import {
    agents: Reading<Vec<ImportAgent>>,
    picked: HashSet<Key>,
    adding: bool,
    /// What was added from here, by where it was, to the name it got.
    /// What each was added as: its name, and that as it's shown.
    added: HashMap<Key, (String, String)>,
    problem: Option<String>,
    scan: Option<Task<()>>,
    copy: Option<Task<()>>,
}

impl Import {
    fn new() -> Self {
        Self { agents: Reading::NotYet, picked: HashSet::new(), adding: false, added: HashMap::new(), problem: None, scan: None, copy: None }
    }

    pub(super) fn half_done(&self) -> bool {
        self.adding || !self.picked.is_empty()
    }

    fn found(&self) -> &[ImportAgent] {
        match &self.agents {
            Reading::Ready(agents) => agents,
            _ => &[],
        }
    }

    /// The ticked ones in the page's order. Ticking one whose name is taken takes the name it says.
    fn picks(&self) -> Vec<ImportPick> {
        self.found()
            .iter()
            .flat_map(|agent| agent.skills.iter().map(move |skill| (agent, skill)))
            .filter(|(agent, skill)| self.picked.contains(&(agent.id.clone(), skill.id.clone())))
            .map(|(agent, skill)| ImportPick { agent: agent.id.clone(), skill: skill.id.clone(), choice: skill.clash.then(|| "keepBoth".to_owned()) })
            .collect()
    }
}

impl MarketplaceView {
    /// The name this computer goes by, for the page's words.
    fn import_from(&self) -> String {
        self.computers()
            .into_iter()
            .find(|computer| computer.here)
            .map(|computer| computer.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| if cfg!(target_os = "macos") { "this Mac".into() } else { "this computer".into() })
    }

    pub(super) fn open_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_sheet(cx);
        self.import = Some(Import::new());
        self.read_import(cx);
        self.focus_sheet(None, window, cx);
    }

    fn read_import(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let read = cx.background_executor().spawn(async move { client.skill_import() });
        let task = cx.spawn(async move |this, cx| {
            let result = read.await;
            this.update(cx, |this, cx| this.import_read(result, cx)).ok();
        });
        let Some(import) = &mut self.import else { return };
        import.agents = Reading::NotYet;
        import.scan = Some(task);
        cx.notify();
    }

    fn import_read(&mut self, result: kuvo_box::Result<SkillImport>, cx: &mut Context<Self>) {
        let Some(import) = &mut self.import else { return };
        import.scan = None;
        import.agents = match result {
            Ok(found) => Reading::Ready(found.agents),
            Err(error) => Reading::Failed(kuvo_box::accounts::said(&error)),
        };
        cx.notify();
    }

    fn pick_import(&mut self, key: &Key, cx: &mut Context<Self>) {
        let Some(import) = self.import.as_mut().filter(|import| !import.adding && !import.added.contains_key(key)) else { return };
        if !import.picked.remove(key) {
            import.picked.insert(key.clone());
        }
        import.problem = None;
        cx.notify();
    }

    fn add_imported(&mut self, cx: &mut Context<Self>) {
        let Some(import) = self.import.as_mut().filter(|import| !import.adding) else { return };
        let picks = import.picks();
        if picks.is_empty() {
            return;
        }
        import.adding = true;
        import.problem = None;
        let client = self.client.clone();
        let copy = cx.background_executor().spawn(async move { client.import_skills(&picks) });
        import.copy = Some(cx.spawn(async move |this, cx| {
            let result = copy.await;
            this.update(cx, |this, cx| this.imported(result, cx)).ok();
        }));
        cx.notify();
    }

    fn imported(&mut self, result: kuvo_box::Result<ImportResult>, cx: &mut Context<Self>) {
        // (Those copied are in Yours, wherever the person has gone since.)
        self.read_now(cx);
        let Some(import) = &mut self.import else { return };
        import.adding = false;
        import.copy = None;
        match result {
            Ok(done) => {
                let mut kept = HashMap::new();
                for copied in &done.copied {
                    let from = if copied.from.is_empty() { &copied.name } else { &copied.from };
                    let place = import.found().iter().filter(|agent| agent.id == copied.agent).flat_map(|agent| &agent.skills).find(|skill| skill.name == *from);
                    if let Some(skill) = place {
                        kept.insert((copied.agent.clone(), skill.id.clone()), (copied.name.clone(), copied.title.clone().unwrap_or_else(|| copied.name.clone())));
                    }
                }
                // (What couldn't be added stays ticked, to try again.)
                import.picked.retain(|key| !kept.contains_key(key));
                import.added.extend(kept);
                import.problem = match (done.failed.first(), done.not_tried.len()) {
                    (None, _) => None,
                    (Some(failed), 0) => Some(format!("{} wasn’t added. {}", failed.title.as_deref().unwrap_or(&failed.name), failed.reason)),
                    (Some(failed), rest) => Some(format!("{} and {rest} more weren’t added. {}", failed.title.as_deref().unwrap_or(&failed.name), failed.reason)),
                };
            }
            Err(error) => import.problem = Some(kuvo_box::accounts::said(&error)),
        }
        cx.notify();
    }

    /// Leaves the page. Copies under way are finished all the same, and Yours shows them.
    pub(super) fn dismiss_import(&mut self, cx: &mut Context<Self>) {
        let Some(import) = self.import.take() else { return };
        if let Some(copy) = import.copy {
            copy.detach();
        }
        cx.notify();
    }

    // ---- Drawn ----

    /// The page, and the bar at its foot while there's something to choose.
    pub(super) fn import_page(&mut self, cx: &mut Context<Self>) -> Option<(AnyElement, Option<AnyElement>)> {
        let import = self.import.as_ref()?;
        let c = cx.theme().colors.clone();
        let head = div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().debug_selector(|| "market-import-title".into()).text_role(TextRole::PaneTitle).text_color(c.text).child("From your other agents"))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Kuvo makes its own copy, for every agent. The originals stay as they are."))
            .into_any_element();
        let from = self.import_from();
        let mut foot = false;
        let body = match &import.agents {
            Reading::NotYet => LoadingRows::new("market-import-loading", format!("Looking in your agents’ folders on {from}"), row_shape()).count(4).into_any_element(),
            Reading::Failed(why) => CouldntLoad::new("market-import-failed", format!("Couldn’t read the agents’ folders on {from}"))
                .then(why.clone())
                .on_retry(cx.listener(|this, _, _, cx| this.read_import(cx)))
                .like_rows(row_shape())
                .into_any_element(),
            Reading::Ready(agents) => {
                let agents: Vec<ImportAgent> = agents.iter().filter(|agent| !agent.skills.is_empty() || !agent.blocked.is_empty()).cloned().collect();
                if agents.is_empty() {
                    // (Where the page looked, so it doesn't read as if Kuvo had none.)
                    kuvo_ui::Empty::new("market-import-none", format!("No skills in your other agents’ folders on {from}"))
                        .then("Skills on another computer are added from that computer.")
                        .into_any_element()
                } else {
                    foot = agents.iter().any(|agent| !agent.skills.is_empty());
                    let groups: Vec<AnyElement> = agents.iter().map(|agent| self.import_group(agent, cx)).collect();
                    div().flex().flex_col().gap(space::S6).children(groups).into_any_element()
                }
            }
        };
        let page = div().debug_selector(|| "market-import-page".into()).flex().flex_col().gap(space::S5).child(head).child(body).into_any_element();
        Some((page, foot.then(|| self.import_foot(cx))))
    }

    fn import_group(&mut self, agent: &ImportAgent, cx: &mut Context<Self>) -> AnyElement {
        let mut rows: Vec<AnyElement> = agent.skills.iter().map(|skill| self.import_row(agent, skill, cx)).collect();
        for blocked in &agent.blocked {
            let c = cx.theme().colors.clone();
            let why = blocked.reason.clone().filter(|why| !why.is_empty()).unwrap_or_else(|| blocked_reason(blocked.state).to_owned());
            let row = ListRow::new(SharedString::from(format!("market-import-blocked-{}-{}", agent.id, blocked.name)), blocked.title.clone().unwrap_or_else(|| blocked.name.clone()))
                .inset()
                .spacing(RowSpacing::Dense)
                .muted(true)
                .start_slot(Checkbox::new(SharedString::from(format!("market-import-pick-{}-{}", agent.id, blocked.name)), false).disabled(true))
                .description_element(div().truncate().text_role(TextRole::RowDetail).text_color(c.text_muted).child(why));
            rows.push(ruled(row, None));
        }
        let count = agent.skills.len() + agent.blocked.len();
        let line = if count == 1 { "1 skill".to_owned() } else { format!("{count} skills") };
        let body = in_columns(rows, !self.narrow());
        group(&format!("import-{}", agent.id), &agent.title, &line, body)
    }

    fn import_row(&mut self, agent: &ImportAgent, skill: &ImportSkill, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let key: Key = (agent.id.clone(), skill.id.clone());
        let (picked, got) = self.import.as_ref().map(|import| (import.picked.contains(&key), import.added.get(&key).cloned())).unwrap_or_default();
        let (line, warns) = match skill.alternative_title.as_ref().or(skill.alternative.as_ref()) {
            // (Said before it's ticked too: the name is what a person would look for afterwards.)
            Some(other) if skill.clash && got.is_none() => (format!("You have one with this name. This one is added as “{other}”."), true),
            _ => (skill.description.clone(), false),
        };
        let view = cx.entity().downgrade();
        let (ticked, pressed) = (key.clone(), key.clone());
        let name = format!("{}-{}", agent.id, skill.id);
        let start = if got.is_some() {
            div().w(space::S4).flex().justify_center().child(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success)).into_any_element()
        } else {
            div()
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Checkbox::new(SharedString::from(format!("market-import-pick-{name}")), picked).on_change(move |_, _, cx| {
                    view.update(cx, |this, cx| this.pick_import(&ticked, cx)).ok();
                }))
                .into_any_element()
        };
        let mut row = ListRow::new(SharedString::from(format!("market-import-{name}")), skill.shown().to_owned()).inset().spacing(RowSpacing::Dense).start_slot(start);
        if !line.is_empty() {
            row = row.description_element(div().truncate().text_role(TextRole::RowDetail).text_color(if warns { c.warning_text } else { c.text_muted }).child(line));
        }
        row = match got {
            Some((name_got, title)) => row.end_slot(added(format!("market-import-added-{name}"), if name_got == skill.name { "Added".into() } else { format!("Added as {title}") }, cx)),
            None => row.on_click(cx.listener(move |this, _, _, cx| this.pick_import(&pressed, cx))),
        };
        ruled(row, None)
    }

    fn import_foot(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let Some(import) = &self.import else { return div().into_any_element() };
        let c = cx.theme().colors.clone();
        let (count, done) = (import.picked.len(), import.added.len());
        let failed = import.problem.is_some();
        let words = match (&import.problem, count, done) {
            (Some(problem), ..) => problem.clone(),
            (None, 0, 0) => "Nothing chosen yet".to_owned(),
            (None, 0, 1) => "1 added. Every agent can use it from its next message.".to_owned(),
            (None, 0, done) => format!("{done} added. Every agent can use them from its next message."),
            _ => String::new(),
        };
        let button = if count == 0 && done > 0 {
            Button::new("market-import-show", "Show in Yours").primary().on_click(cx.listener(|this, _, _, cx| this.show_imported(cx)))
        } else {
            let label = match count {
                0 => "Add Skills".to_owned(),
                1 => "Add 1 Skill".to_owned(),
                _ => format!("Add {count} Skills"),
            };
            Button::new("market-import-add", label).primary().in_place().loading(import.adding).disabled(count == 0).on_click(cx.listener(|this, _, _, cx| this.add_imported(cx)))
        };
        div()
            .debug_selector(|| "market-foot".into())
            .w_full()
            .min_h(px(56.))
            .flex()
            .items_center()
            .gap(space::S2)
            .child(div().debug_selector(|| "market-foot-words".into()).flex_1().min_w_0().text_ui(TypeSize::Small).text_color(if failed { c.danger } else { c.text_muted }).child(words))
            .child(button)
            .into_any_element()
    }

    #[cfg(feature = "stand-in")]
    /// A picture's state: still looking, a few ticked, or those added.
    pub(super) fn sample_import(&mut self, chosen: Option<bool>, cx: &mut Context<Self>) {
        let Some(import) = &mut self.import else { return };
        let Some(chosen) = chosen else {
            import.agents = Reading::NotYet;
            return;
        };
        for (agent, skill) in [("claude", "accessibility-audit"), ("claude", "github-actions"), ("codex", "release"), ("cursor", "component-tests")] {
            let id = import.found().iter().filter(|each| each.id == agent).flat_map(|each| &each.skills).find(|each| each.name == skill).map(|each| each.id.clone());
            import.picked.extend(id.map(|id| (agent.to_owned(), id)));
        }
        if !chosen {
            self.add_imported(cx);
        }
    }

    /// Yours, with what was just added marked in it.
    fn show_imported(&mut self, cx: &mut Context<Self>) {
        let mut ids: Vec<String> = self.import.as_ref().map(|import| import.added.values().map(|(name, _)| name.clone()).collect()).unwrap_or_default();
        ids.sort();
        self.dismiss_import(cx);
        self.show_half(Half::Yours, cx);
        self.home.cursor = ids.first().cloned();
        self.home.mark(ids);
    }
}

/// COMPAT(2027-03-22): why, from a box that names only the kind of trouble.
fn blocked_reason(state: ImportState) -> &'static str {
    match state {
        ImportState::Linked => "Its folder is a link to another place.",
        ImportState::TooLarge => "Too large to bring over.",
        ImportState::ContainsLink => "It holds a link to a file elsewhere.",
        ImportState::Unreadable => "Its folder can’t be read.",
        ImportState::Unknown => "Can’t be brought over.",
    }
}
