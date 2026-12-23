//! One thing, as a page: a skill, what an update changes, and what was deleted lately. Its tile,
//! its name and what can be done with it are at the top; what the box says about it (`about`)
//! follows, then what's in it. Escape and the window's Back leave it; there's nothing to close.

use kuvo_box::marketplace::about::{About, Fact};
use kuvo_ui::markdown::Markdown;
use kuvo_ui::{Card, CouldntLoad, Empty, LoadingRows};

use super::home::{Half, MarketEvent, TILE, TILE_LARGE, added, row_shape};
use super::look::without_front;
use super::*;

/// The widest line of words that's still easy to read.
pub(super) const READING: f32 = 680.;

/// What a page says of itself: a sentence as it is, or in a card's frame where a line goes with it
/// (beside it, a page's width would squeeze the first).
pub(super) fn notice(id: &'static str, tone: Tone, words: impl Into<SharedString>) -> Notice {
    let words = words.into();
    let two = words.contains(": ");
    let said = Notice::said(id, tone, words);
    if two { said.callout() } else { said }
}

impl MarketplaceView {
    /// What's known of a skill before its details are: its row's words.
    fn skill_from_row(&self, id: &str) -> About {
        self.page().and_then(|page| page.row(id)).map_or_else(
            || About { title: id.to_owned(), ..About::default() },
            |row| About {
                title: row.title.clone(),
                line: row.by.as_ref().filter(|by| !by.is_empty()).map(|by| format!("by {by}")).unwrap_or_default(),
                icon: row.icon.clone(),
                picture: row.picture.clone(),
                ..About::default()
            },
        )
    }

    /// The top of a page about one thing.
    pub(super) fn page_top(&mut self, about: &About, logo: bool, actions: Vec<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let maker = about.line.strip_prefix("by ").filter(|_| about.picture.is_some() && !logo).map(str::to_owned);
        let tile = self.picture_tile(TILE_LARGE, about.picture.as_deref(), logo, about.icon.as_deref(), maker.as_deref(), cx);
        self.found_head(tile, about.title.clone(), about.line.clone(), actions, cx)
    }

    pub(super) fn page_facts(&mut self, facts: &[Fact], cx: &mut Context<Self>) -> Option<AnyElement> {
        if facts.is_empty() {
            return None;
        }
        let mut rows = vec![Divider::horizontal().into_any_element()];
        for fact in facts {
            let value = match fact.link.clone() {
                Some(link) => {
                    let c = cx.theme().colors.clone();
                    let open = Button::new(SharedString::from(format!("market-fact-{}", slug(&fact.name))), fact.value.clone())
                        .ghost()
                        .hanging()
                        .size(ButtonSize::Small)
                        .away()
                        .on_click(move |_, _, cx| kuvo_ui::links::open(&link, kuvo_ui::links::Place::Marketplace, cx));
                    div()
                        .flex()
                        .flex_col()
                        .child(div().flex().child(open))
                        .children(fact.under.clone().map(|under| div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(under)))
                        .into_any_element()
                }
                None => self.told(fact.value.clone(), fact.under.clone(), cx),
            };
            rows.push(self.fact(fact.name.clone().into(), value, cx));
        }
        Some(div().debug_selector(|| "market-facts".into()).flex().flex_col().children(rows).into_any_element())
    }

    /// What stopped the last thing done on this page, until the next.
    pub(super) fn page_problem(&self) -> Option<AnyElement> {
        self.sheet_problem.clone().map(|problem| notice("market-page-problem", Tone::Error, problem).into_any_element())
    }

    pub(super) fn page_column(&self, selector: &'static str, parts: Vec<AnyElement>) -> AnyElement {
        div().debug_selector(move || selector.into()).flex().flex_col().gap(space::S4).children(parts).into_any_element()
    }

    // ---- A skill ----

    pub(super) fn skill_page(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Skill(sheet)) = &self.sheet else { return None };
        let (id, file, fresh, checking, checked) = (sheet.id.clone(), sheet.file, sheet.just_added, sheet.checking, sheet.checked.clone());
        let details = match &sheet.details {
            Reading::Ready(details) => details.clone(),
            Reading::Failed(why) => {
                let (why, about) = (why.clone(), self.skill_from_row(&id));
                let top = self.page_top(&about, false, Vec::new(), cx);
                let failed = CouldntLoad::new("market-page-failed", "Couldn’t open this skill")
                    .then(why)
                    .on_retry(cx.listener(|this, _, window, cx| this.retry_sheet(window, cx)))
                    .retrying(self.working)
                    .like_rows(row_shape());
                return Some(self.page_column("market-skill-page", vec![top, failed.into_any_element()]));
            }
            Reading::NotYet => {
                let about = self.skill_from_row(&id);
                let top = self.page_top(&about, false, Vec::new(), cx);
                let reading = LoadingRows::new("market-page-loading", "Opening the skill", row_shape()).count(3);
                return Some(self.page_column("market-skill-page", vec![top, reading.into_any_element()]));
            }
        };
        let about = details.told();
        let actions = self.skill_actions(&details, &about, fresh, cx);
        let mut parts = vec![self.page_top(&about, false, actions, cx)];
        parts.extend(self.page_problem());
        // One note at a time: what was just done, else what's out, else how it stands.
        if fresh {
            parts.push(notice("market-page-added", Tone::Success, "Every agent can use it from its next message, on all your computers.").into_any_element());
        } else if checking {
            let spinner = kuvo_ui::small::spinner("market-page-checking-spinner", IconSize::Nav, cx.theme().colors.text_muted);
            parts.push(notice("market-page-checking", Tone::Info, "Looking for a newer version…").leading(spinner).into_any_element());
        } else if let Some(checked) = checked {
            parts.push(notice("market-page-checked", Tone::Success, checked).into_any_element());
        } else if let Some(update) = about.update.clone() {
            let of = id.clone();
            parts.push(
                Notice::inline("market-page-update", Tone::Info, update)
                    .action("See What Changed", cx.listener(move |this, _, window, cx| this.open_update(&of, window, cx)))
                    .into_any_element(),
            );
        } else if details.item.enabled == Some(false) {
            parts.push(notice("market-page-off", Tone::Info, "Off. No agent uses it until you turn it on.").into_any_element());
        }
        if let Some(status) = &details.item.status {
            parts.push(notice("market-page-status", Tone::Info, status.words.clone()).into_any_element());
        }
        if !about.description.is_empty() {
            parts.push(self.page_words(about.description.clone(), cx));
        }
        parts.extend(self.page_facts(&about.facts, cx));
        parts.extend(self.skill_file(&details.files, file, cx));
        Some(self.page_column("market-skill-page", parts))
    }

    pub(super) fn page_words(&self, words: String, cx: &mut Context<Self>) -> AnyElement {
        let text = cx.theme().colors.text;
        div().debug_selector(|| "market-page-words".into()).max_w(px(READING)).text_role(TextRole::Reading).text_color(text).child(words).into_any_element()
    }

    /// The one thing most would do next, the switch, and the rest under More.
    fn skill_actions(&mut self, details: &SkillDetails, about: &About, fresh: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let item = &details.item;
        let action = |id: &str| item.actions.iter().find(|action| action.id == id).cloned();
        let mut out = Vec::new();
        // (Just added, and not read again yet: never offered a second time.)
        if let Some(add) = action("add").filter(|_| !fresh) {
            out.push(
                Button::new("market-page-add", "Add Skill")
                    .primary()
                    .in_place()
                    .loading(self.working)
                    .on_click(cx.listener(move |this, _, window, cx| this.skill_action(&add, window, cx)))
                    .into_any_element(),
            );
            return out;
        }
        let draft = try_words(&about.title, true);
        // (One you wrote, first; someone else's, under More, as it becomes your own copy.)
        let changes = details.changes && self.writes_skills();
        let yours = action("edit").is_some();
        let try_it = |cx: &mut Context<Self>| {
            let draft = draft.clone();
            Button::new("market-page-try", "Try It").on_click(cx.listener(move |_, _, _, cx| cx.emit(MarketEvent::Draft(draft.clone()))))
        };
        // (Off, no agent has it: nothing to try till it's on again.)
        let off = item.enabled == Some(false);
        let mut offers_try = false;
        if about.update.is_some() {
            out.push(Button::new("market-page-update-now", "Update").primary().in_place().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.confirm_skill_update(window, cx))).into_any_element());
        } else if changes && yours && !fresh {
            let id = item.id.clone();
            out.push(Button::new("market-page-change", "Change…").in_place().loading(self.working).on_click(cx.listener(move |this, _, window, cx| this.skill_chat(Some(id.clone()), window, cx))).into_any_element());
        } else if !off {
            if fresh {
                out.push(added("market-page-just-added".into(), "Added".into(), cx));
            }
            offers_try = true;
            out.push(try_it(cx).when(fresh, Button::primary).into_any_element());
        }
        if let Some(on) = item.enabled {
            let (id, view, why) = (item.id.clone(), cx.entity().downgrade(), item.switch_why.clone());
            let tip: SharedString = why.clone().unwrap_or_else(|| if on { "On: every agent can use it".into() } else { "Off: no agent uses it".into() }).into();
            out.push(
                div()
                    .id("market-page-switch")
                    .debug_selector(|| "market-page-switch".into())
                    .px(space::S1)
                    .tooltip(move |_, cx| Tooltip::new(tip.clone()).build(cx))
                    .child(Switch::new("market-page-switch-control", on).disabled(why.is_some()).on_change(move |on, window, cx| {
                        view.update(cx, |this, cx| this.switch_skill(id.clone(), on, window, cx)).ok();
                    }))
                    .into_any_element(),
            );
        }
        let (check, remove) = (action("update-preview"), action("remove"));
        let change = (changes && (fresh || !yours || about.update.is_some())).then(|| item.id.clone());
        if check.is_some() || remove.is_some() || change.is_some() {
            out.push(self.skill_more(check, change, remove, (!offers_try && !off).then(|| draft.clone()), cx));
        }
        out
    }

    fn skill_more(&self, check: Option<MarketAction>, change: Option<String>, remove: Option<MarketAction>, draft: Option<String>, cx: &mut Context<Self>) -> AnyElement {
        let view = cx.entity().downgrade();
        let trigger = Button::icon_only("market-page-more-open", IconName::More, "More actions").ghost().quiet().icon_size(IconSize::Nav);
        let menu = PopoverMenu::button("market-page-more", trigger, move |_, cx| {
            let act = |label: &str, icon: IconName, action: MarketAction| {
                let view = view.clone();
                MenuEntry::new(label.to_owned()).icon(icon).on_select(move |window, cx| {
                    view.update(cx, |this, cx| if action.confirm.is_some() { this.ask_first(action.clone(), window, cx) } else { this.skill_action(&action, window, cx) }).ok();
                })
            };
            let (check, change, remove, draft) = (check.clone(), change.clone(), remove.clone(), draft.clone());
            let (rest, view, changing) = (draft.is_some() || change.is_some() || check.is_some(), view.clone(), view.clone());
            let entries = [
                draft.map(|draft| {
                    MenuEntry::new("Try It").icon(IconName::Message).on_select(move |_, cx| {
                        view.update(cx, |_, cx| cx.emit(MarketEvent::Draft(draft.clone()))).ok();
                    })
                }),
                change.map(|id| {
                    MenuEntry::new("Change…").icon(IconName::Pencil).on_select(move |window, cx| {
                        changing.update(cx, |this, cx| this.skill_chat(Some(id.clone()), window, cx)).ok();
                    })
                }),
                check.map(|check| act("Check for an Update", IconName::Refresh, check)),
            ];
            let remove = remove.map(|remove| act("Remove…", IconName::Trash, remove).destructive());
            cx.new(move |cx| {
                let menu = entries.into_iter().flatten().fold(Menu::new(cx).width(px(220.)), Menu::entry);
                match remove {
                    Some(remove) if rest => menu.separator().entry(remove),
                    Some(remove) => menu.entry(remove),
                    None => menu,
                }
            })
        });
        div().debug_selector(|| "market-page-more".into()).flex_none().child(menu.align_right()).into_any_element()
    }

    /// SKILL.md as it reads, or another of the skill's files as it is.
    fn skill_file(&self, files: &[SkillFile], picked: usize, cx: &mut Context<Self>) -> Option<AnyElement> {
        let file = files.get(picked).or(files.first())?;
        let c = cx.theme().colors.clone();
        let name = if files.len() > 1 {
            let names: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
            let view = cx.entity().downgrade();
            let trigger = kuvo_ui::Dropdown::new("market-page-file", file.path.clone()).quiet().max_width(px(420.)).tab_stop().into_any_element();
            let menu = PopoverMenu::new("market-page-files", trigger, move |_, cx| {
                let (names, view) = (names.clone(), view.clone());
                cx.new(move |cx| {
                    names.into_iter().enumerate().fold(Menu::new(cx).width(px(340.)), |menu, (ix, name)| {
                        let view = view.clone();
                        menu.entry(MenuEntry::new(name).checked(ix == picked).on_select(move |_, cx| {
                            view.update(cx, |this, cx| {
                                if let Some(Sheet::Skill(sheet)) = &mut this.sheet {
                                    sheet.file = ix;
                                    cx.notify();
                                }
                            })
                            .ok();
                        }))
                    })
                })
            });
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(space::S3)
                .child(menu)
                .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("{} files", files.len())))
                .into_any_element()
        } else {
            div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(file.path.clone()).into_any_element()
        };
        let body = match file.text() {
            Some(text) if file.path.to_lowercase().ends_with(".md") => Markdown::new(SharedString::from(format!("market-page-text-{picked}")), without_front(&text)).into_any_element(),
            Some(text) => kuvo_ui::code_block::CodeBlock::new(SharedString::from(format!("market-page-code-{picked}")), text).compact().wrap(true).into_any_element(),
            None => Empty::new("market-page-binary", "This file isn’t text, so there’s nothing to read here.").line().into_any_element(),
        };
        Some(Card::new().selector("market-page-text").dense().child(name).child(body).into_any_element())
    }

    // ---- An update ----

    /// What a newer version changes, before Update installs exactly that.
    pub(super) fn update_page(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Sheet::Update(sheet)) = &self.sheet else { return None };
        let (id, opened, staged) = (sheet.id.clone(), sheet.opened.clone(), sheet.staged.is_some());
        let details = match &sheet.details {
            Reading::Ready(details) => details.clone(),
            Reading::Failed(why) => {
                let (why, about) = (why.clone(), self.skill_from_row(&id));
                let top = self.page_top(&about, false, Vec::new(), cx);
                let failed = CouldntLoad::new("market-page-failed", "Couldn’t read this update")
                    .then(why)
                    .on_retry(cx.listener(|this, _, window, cx| this.retry_sheet(window, cx)))
                    .retrying(self.working)
                    .like_rows(row_shape());
                return Some(self.page_column("market-update-page", vec![top, failed.into_any_element()]));
            }
            Reading::NotYet => {
                let about = self.skill_from_row(&id);
                let top = self.page_top(&about, false, Vec::new(), cx);
                let reading = LoadingRows::new("market-page-loading", "Reading what changed", row_shape()).count(3);
                return Some(self.page_column("market-update-page", vec![top, reading.into_any_element()]));
            }
        };
        let mut about = details.told();
        let update = Button::new("market-page-update-now", "Update").primary().in_place().loading(self.working).on_click(cx.listener(|this, _, window, cx| this.confirm_skill_update(window, cx))).into_any_element();
        let Some(available) = details.available.clone() else {
            // (An older computer found one without saying what it changes; else it was updated
            // meanwhile, on another computer or by itself.)
            let top = self.page_top(&about, false, if staged { vec![update] } else { Vec::new() }, cx);
            let mut parts = vec![top];
            parts.extend(self.page_problem());
            parts.push(if staged {
                notice("market-page-staged", Tone::Info, "A newer version is ready.").into_any_element()
            } else {
                notice("market-page-current", Tone::Success, "You have the newest version.").into_any_element()
            });
            return Some(self.page_column("market-update-page", parts));
        };
        if let Some(line) = available.line.clone() {
            about.line = line;
        }
        let mut parts = vec![self.page_top(&about, false, vec![update], cx)];
        parts.extend(self.page_problem());
        parts.extend(available.words.clone().map(|words| self.page_words(words, cx)));
        if available.changes.is_empty() {
            parts.push(Empty::new("market-update-empty", "This computer can’t show what changed.").line().into_any_element());
        }
        for (ix, change) in available.changes.iter().enumerate() {
            let what = match change.status.as_str() {
                "added" => format!("{} (new)", change.path),
                "deleted" => format!("{} (deleted)", change.path),
                _ => change.path.clone(),
            };
            let path = change.path.clone();
            let shown = if change.patch.is_empty() {
                Card::new().dense().child(div().text_ui(TypeSize::Caption).text_color(cx.theme().colors.text_muted).child(format!("{what}: this file isn’t text, so its changes can’t be shown."))).into_any_element()
            } else {
                let whole = opened.contains(&ix);
                DiffView::new(SharedString::from(format!("market-update-diff-{ix}")), Rc::new(parse_patch(&change.patch)))
                    .title(what)
                    .counts(change.additions as usize, change.deletions as usize)
                    .whole(whole)
                    .on_toggle({
                        let view = cx.entity().downgrade();
                        move |_, cx| {
                            view.update(cx, |this, cx| {
                                if let Some(Sheet::Update(sheet)) = &mut this.sheet
                                    && !sheet.opened.remove(&ix)
                                {
                                    sheet.opened.insert(ix);
                                }
                                cx.notify();
                            })
                            .ok();
                        }
                    })
                    .into_any_element()
            };
            parts.push(div().debug_selector(move || format!("market-update-file-{path}")).child(shown).into_any_element());
        }
        Some(self.page_column("market-update-page", parts))
    }

    // ---- Recently Deleted ----

    /// What was deleted lately: each with how long it's kept, and Restore.
    pub(super) fn deleted_page(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !matches!(self.sheet, Some(Sheet::Deleted)) {
            return None;
        }
        let c = cx.theme().colors.clone();
        let deleted = self.skills_area().and_then(|area| area.here.as_ref()).and_then(|here| here.deleted.clone());
        let head = div()
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().text_role(TextRole::PaneTitle).text_color(c.text).child("Recently Deleted"))
            .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Skills stay here for 30 days."))
            .into_any_element();
        let mut parts = vec![head];
        parts.extend(self.problem.clone().map(|problem| notice("market-page-problem", Tone::Error, problem).into_any_element()));
        let items = deleted.as_ref().map(|deleted| deleted.items.clone()).unwrap_or_default();
        let known = matches!(self.market, Reading::Ready(_));
        if items.is_empty() {
            parts.push(if known { Empty::new("market-deleted-none", "Nothing here.").line().into_any_element() } else { LoadingRows::new("market-page-loading", "Looking for deleted skills", row_shape()).count(2).into_any_element() });
            return Some(self.page_column("market-deleted-page", parts));
        }
        let mut rows = Vec::new();
        for item in items {
            let key = slug(&item.id);
            let tile = self.picture_tile(TILE, None, false, Some("trash"), None, cx);
            let busy = self.restoring.as_deref() == Some(item.id.as_str());
            let id = item.id.clone();
            let mut row = ListRow::new(SharedString::from(format!("market-deleted-{key}")), item.title.clone()).inset().spacing(RowSpacing::Dense).start_slot(tile).description(item.summary.clone());
            if let Some(left) = item.detail.clone().filter(|left| !left.is_empty()) {
                row = row.end_slot(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(left));
            }
            row = row.end_slot(
                Button::new(SharedString::from(format!("market-restore-{key}")), "Restore")
                    .size(ButtonSize::Small)
                    .in_place()
                    .loading(busy)
                    .disabled(self.restoring.is_some() && !busy)
                    .on_click(cx.listener(move |this, _, window, cx| this.restore(id.clone(), window, cx))),
            );
            rows.push(super::home::ruled(row, None));
        }
        parts.push(div().flex().flex_col().children(rows).into_any_element());
        Some(self.page_column("market-deleted-page", parts))
    }

    /// Brings a deleted skill back, and shows it where it is again.
    pub(super) fn restore(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.restoring.is_some() {
            return;
        }
        self.restoring = Some(id.clone());
        self.problem = None;
        let of = deleted_name(&id).to_owned();
        self.run(
            move |client| client.restore_skill(&id),
            move |this, done, _, cx| {
                this.restoring = None;
                match done {
                    Ok(_) => {
                        this.show_half(Half::Yours, cx);
                        this.home.mark(vec![of]);
                    }
                    Err(error) => this.problem = Some(kuvo_box::accounts::said(&error)),
                }
                this.read_now(cx);
            },
            window,
            cx,
        );
    }
}

/// A deleted skill's name: the box lists it by that and when it was deleted (`notes-1761400000`).
pub(super) fn deleted_name(id: &str) -> &str {
    match id.rsplit_once('-') {
        Some((name, at)) if at.len() >= 9 && at.bytes().all(|byte| byte.is_ascii_digit()) => name,
        _ => id,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_deleted_skill_is_known_by_the_name_it_had() {
        assert_eq!(super::deleted_name("release-notes-1761400000"), "release-notes");
        assert_eq!(super::deleted_name("top-10"), "top-10");
    }
}
