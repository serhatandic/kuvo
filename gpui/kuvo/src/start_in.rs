//! Start in: where a new session starts, opened from the project's name over its message box. Every
//! project of every computer is in one list, each computer's under its name, and picking one moves
//! Runs on to its computer. Typing finds one by name; New Project… and No project stay in view under
//! the list. It reads nothing as it opens (the lists have it all) and draws only the rows in sight,
//! so it opens at once with hundreds of them too.

use std::rc::Rc;

use gpui::{
    AppContext as _, Context, DismissEvent, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement as _, IntoElement, Render, ScrollStrategy, Styled as _, Subscription,
    UniformListScrollHandle, WeakEntity, Window, px,
};
use kuvo_box::models::StartIn as Place;
use kuvo_ui::{
    IconName, PickerItem, PickerList, SearchField, TextField, TextFieldEvent,
    picker::{PICKER_HEADER, PICKER_ROW},
    popover::CARD_INSET,
    theme::scaled,
};

use crate::workspace::{
    StartGroup, StartProject, Workspace,
    search::results::{bold, matches},
};

/// The rows shown before the list scrolls; the half says there's more.
const SHOWN: f32 = 10.5;

/// What can be picked.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Choice {
    Project(String),
    New,
    Nothing,
}

/// A row of the list.
#[derive(Clone)]
enum Row {
    Computer { id: String, words: String },
    /// `place`, which of the choices it is (none: its computer isn't answering).
    Project { project: StartProject, place: Option<usize> },
    Reading { id: String },
}

pub struct StartIn {
    workspace: WeakEntity<Workspace>,
    field: Entity<TextField>,
    groups: Vec<StartGroup>,
    rows: Rc<Vec<Row>>,
    /// How many rows it opened with: the list stays that tall as typing narrows it.
    opened_with: usize,
    /// What the keyboard or the pointer is on.
    at: Option<Choice>,
    /// Where a new session starts now.
    picked: Choice,
    /// Whether a project can be made now.
    makes: bool,
    scroll: UniformListScrollHandle,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<DismissEvent> for StartIn {}

impl Focusable for StartIn {
    fn focus_handle(&self, cx: &gpui::App) -> FocusHandle {
        self.field.focus_handle(cx)
    }
}

impl StartIn {
    pub fn new(workspace: Entity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let field = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Find a project"));
        let typed = cx.subscribe_in(&field, window, |this, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Changed => this.find(cx),
            TextFieldEvent::Submit(_) => {
                if let Some(choice) = this.at.clone() {
                    this.close(Some(choice), window, cx);
                }
            }
            TextFieldEvent::Cancel => this.close(None, window, cx),
        });
        // (A project made meanwhile, a computer that went away or came back.)
        let changed = cx.observe(&workspace, |this, workspace, cx| {
            this.read(&workspace, cx);
            this.lay_out(cx);
            cx.notify();
        });
        let mut this = Self {
            workspace: workspace.downgrade(),
            field,
            groups: Vec::new(),
            rows: Rc::default(),
            opened_with: 0,
            at: None,
            picked: Choice::Nothing,
            makes: false,
            scroll: UniformListScrollHandle::new(),
            _subscriptions: [typed, changed],
        };
        this.read(&workspace, cx);
        this.at = Some(this.picked.clone());
        this.lay_out(cx);
        this.opened_with = this.rows.len();
        this.show(ScrollStrategy::Center);
        this
    }

    /// The projects and what's picked, as the workspace has them.
    fn read(&mut self, workspace: &Entity<Workspace>, cx: &gpui::App) {
        let workspace = workspace.read(cx);
        self.groups = workspace.start_groups(cx);
        self.picked = workspace.start_project().map_or(Choice::Nothing, Choice::Project);
        self.makes = workspace.can_add_project();
    }

    fn query(&self, cx: &gpui::App) -> String {
        self.field.read(cx).text().trim().to_owned()
    }

    /// The rows for what's typed. A name has every word of it; a computer's name shows while one of
    /// its projects does. What was highlighted stays so while it's there.
    fn lay_out(&mut self, cx: &gpui::App) {
        let query = self.query(cx);
        let words: Vec<&str> = query.split_whitespace().collect();
        let named = self.groups.iter().any(|group| group.computer.is_some());
        let mut rows = Vec::new();
        let mut places = 0;
        for group in &self.groups {
            let id = group.computer.clone().unwrap_or_else(|| "here".to_owned());
            let found: Vec<&StartProject> = group.projects.iter().filter(|project| words.iter().all(|word| !matches(&project.name, word).is_empty())).collect();
            let reading = group.reading && group.away.is_none() && words.is_empty();
            if found.is_empty() && !reading {
                continue;
            }
            if named {
                let words = match &group.away {
                    Some(away) => format!("{} · {away}", group.name),
                    None => group.name.clone(),
                };
                rows.push(Row::Computer { id: id.clone(), words });
            }
            rows.extend(found.into_iter().map(|project| {
                let place = group.away.is_none().then(|| {
                    places += 1;
                    places
                });
                Row::Project { project: project.clone(), place }
            }));
            if reading {
                rows.push(Row::Reading { id });
            }
        }
        self.rows = Rc::new(rows);
        if self.at.as_ref().is_some_and(|at| !self.choices().contains(at)) {
            self.at = self.first();
        }
    }

    /// Typed: the first one found is highlighted, or, with nothing typed, what's picked.
    fn find(&mut self, cx: &mut Context<Self>) {
        self.lay_out(cx);
        self.at = if self.query(cx).is_empty() { Some(self.picked.clone()).filter(|picked| self.choices().contains(picked)).or_else(|| self.first()) } else { self.first() };
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.show(ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The first project that can be picked.
    fn first(&self) -> Option<Choice> {
        self.choices().into_iter().next().filter(|choice| matches!(choice, Choice::Project(_)))
    }

    /// What the keyboard walks, in order.
    fn choices(&self) -> Vec<Choice> {
        let projects = self.rows.iter().filter_map(|row| match row {
            Row::Project { project, place: Some(_) } => Some(Choice::Project(project.key.clone())),
            _ => None,
        });
        projects.chain(self.makes.then_some(Choice::New)).chain([Choice::Nothing]).collect()
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let choices = self.choices();
        let last = choices.len() - 1;
        let next = match self.at.as_ref().and_then(|at| choices.iter().position(|choice| choice == at)) {
            Some(at) => at.saturating_add_signed(by).min(last),
            None if by > 0 => 0,
            None => last,
        };
        self.at = Some(choices[next].clone());
        self.show(ScrollStrategy::Nearest);
        cx.notify();
    }

    /// Scrolls the highlighted project into view, clear of its computer's name over it.
    fn show(&self, strategy: ScrollStrategy) {
        let Some(Choice::Project(key)) = &self.at else { return };
        let Some(row) = self.rows.iter().position(|row| matches!(row, Row::Project { project, .. } if project.key == *key)) else { return };
        let over = usize::from(matches!(self.rows.first(), Some(Row::Computer { .. })));
        self.scroll.scroll_to_item_with_offset(row, strategy, over);
    }

    /// Closes it, with what was picked, if anything was: you write next, so the keyboard goes to the
    /// message box (New Project…'s sheet takes it from there).
    fn close(&mut self, choice: Option<Choice>, window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(DismissEvent);
        let Some(workspace) = self.workspace.upgrade() else { return };
        window.defer(cx, move |window, cx| {
            workspace.update(cx, |workspace, cx| {
                window.focus(&workspace.landing().focus_handle(cx), cx);
                match choice {
                    Some(Choice::Project(key)) => {
                        workspace.pick_project(&key, cx);
                    }
                    Some(Choice::New) => workspace.add_project(window, cx),
                    Some(Choice::Nothing) => workspace.pick_place(Place::Chat, cx),
                    None => {}
                }
            });
        });
    }

    fn item(&self, item: PickerItem, choice: Choice, cx: &mut Context<Self>) -> PickerItem {
        let (hovered, picked) = (choice.clone(), choice.clone());
        item.highlighted(self.at.as_ref() == Some(&choice))
            .on_hover(cx.listener(move |this, on: &bool, _, cx| {
                if *on && this.at.as_ref() != Some(&hovered) {
                    this.at = Some(hovered.clone());
                    cx.notify();
                }
            }))
            .on_click(cx.listener(move |this, _, window, cx| this.close(Some(picked.clone()), window, cx)))
    }

    fn row(&self, at: usize, query: &str, choices: usize, cx: &mut Context<Self>) -> PickerItem {
        match &self.rows[at] {
            Row::Computer { id, words } => PickerItem::heading(format!("start-in-on-{id}"), words.clone()),
            Row::Reading { id } => PickerItem::new(format!("start-in-reading-{id}"), "Reading projects…").quiet(),
            Row::Project { project, place } => {
                let choice = Choice::Project(project.key.clone());
                let mut item = PickerItem::new(format!("start-in-{}", project.key), project.name.clone())
                    .leading_icon(IconName::Folder)
                    .found(bold(&project.name, query), Vec::new(), Vec::new())
                    .checked(self.picked == choice)
                    .checked_selector(format!("start-in-{}-on", project.key));
                if let Some(folder) = &project.folder {
                    item = item.detail(folder.clone());
                }
                match place {
                    Some(place) => self.item(item.place(*place, choices), choice, cx),
                    None => item.quiet(),
                }
            }
        }
    }
}

impl Render for StartIn {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.query(cx);
        let tall = |rows: f32| scaled(PICKER_ROW) * rows + CARD_INSET * 2.;
        // (What's over and under the list: the search and the two choices.)
        let around = scaled(PICKER_HEADER) + tall(2.) + px(4.);
        let height = tall((self.opened_with.max(1) as f32).min(SHOWN)).min(kuvo_ui::anchor::most_height(window) - around);
        let none = if query.is_empty() { "No projects yet.".to_owned() } else { format!("No project matches “{query}”.") };
        let new = PickerItem::new("start-in-new", "New Project…").leading_icon(IconName::Plus).detail("⌘O");
        let new = if self.makes { self.item(new, Choice::New, cx) } else { new.quiet() };
        let nothing = PickerItem::new("start-in-none", "No project").leading_icon(IconName::Message).detail("a chat").checked(self.picked == Choice::Nothing);
        let nothing = self.item(nothing, Choice::Nothing, cx);
        let choices = self.choices().len();
        let headings = self.rows.iter().enumerate().filter_map(|(at, row)| if let Row::Computer { words, .. } = row { Some((at, words.clone().into())) } else { None }).collect();
        let this = cx.entity().downgrade();
        PickerList::new("start-in")
            .w(px(300.))
            .spoken("Start in")
            .capture_action(cx.listener(|this, _: &kuvo_ui::text_field::Up, _, cx| {
                this.step(-1, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|this, _: &kuvo_ui::text_field::Down, _, cx| {
                this.step(1, cx);
                cx.stop_propagation();
            }))
            .on_mouse_down_out(cx.listener(|_, _, _, cx| cx.emit(DismissEvent)))
            .search(SearchField::new("start-in-find", &self.field).bare().header())
            .rows(self.rows.len(), &self.scroll, move |at, _, cx| {
                this.update(cx, |this, cx| this.row(at, &query, choices, cx)).unwrap_or_else(|_| PickerItem::new("start-in-gone", ""))
            })
            .headings(headings)
            .height(height)
            .empty(none)
            .under([new, nothing])
    }
}
