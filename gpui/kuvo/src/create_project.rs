//! Create Project (the + at Projects, File › Open Folder…): a sheet with the project's name and
//! its source folders. A project is one computer's: a session runs on one computer, and its agent
//! works only in that computer's folders. So the computer is picked once ("Add a folder on
//! [this computer ▾]"), every folder is on it, and the pick stays put while any folder is listed.
//! This computer's folders come through the system's folder picker; another computer's through
//! its box's folder listing (`kuvo/folders`). Create asks that computer's box to keep it
//! (`PUT kuvo/projects`): the first folder its `directory`, the others its `folders`.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::folders::Folder;
use kuvo_box::models::RunsOnComputer;
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::text_field::{TextField, TextFieldEvent};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu, PopoverMenuHandle},
    theme::{radius, space},
};

/// What the sheet tells the workspace: the project was made (its list is read again), or not.
pub enum CreateProjectEvent {
    Created,
    Cancelled,
}

/// Another computer's folders, read one folder at a time through its box.
struct Browsing {
    path: String,
    back: Option<String>,
    folder: Option<Folder>,
    problem: Option<String>,
    _read: Option<Task<()>>,
}

pub struct CreateProject {
    /// The window's own box.
    home: BoxClient,
    live: bool,
    /// Your computers, as Runs on lists them.
    computers: Vec<RunsOnComputer>,
    /// The computer picked, by its key (none: the window's own).
    on: Option<String>,
    name: Entity<TextField>,
    /// The folders added, in order: the first is the project's own folder.
    folders: Vec<String>,
    browsing: Option<Browsing>,
    creating: bool,
    refused: Option<String>,
    focus: FocusHandle,
    focus_name: bool,
    menu: PopoverMenuHandle,
    _name_events: Subscription,
    _task: Option<Task<()>>,
}

impl EventEmitter<CreateProjectEvent> for CreateProject {}

impl Focusable for CreateProject {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl CreateProject {
    pub fn new(home: BoxClient, live: bool, computers: Vec<RunsOnComputer>, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new(cx).placeholder("Project name").bare());
        let name_events = cx.subscribe(&name, |this: &mut Self, _, event: &TextFieldEvent, cx| {
            match event {
                TextFieldEvent::Submit(_) => this.create(cx),
                TextFieldEvent::Cancel => cx.emit(CreateProjectEvent::Cancelled),
                TextFieldEvent::Changed => {}
            }
            cx.notify();
        });
        Self {
            home,
            live,
            computers,
            on: None,
            name,
            folders: Vec::new(),
            browsing: None,
            creating: false,
            refused: None,
            focus: cx.focus_handle(),
            focus_name: true,
            menu: PopoverMenuHandle::default(),
            _name_events: name_events,
            _task: None,
        }
    }

    pub fn folders(&self) -> &[String] {
        &self.folders
    }

    /// The computer picked, by its key (none: the window's own).
    pub fn on(&self) -> Option<&str> {
        self.on.as_deref()
    }

    /// Whether the computer can still be changed: only while no folder is listed.
    pub fn computer_locked(&self) -> bool {
        !self.folders.is_empty()
    }

    /// Picks the computer the project is on (none: the window's own). Not once a folder is in.
    pub fn pick_computer(&mut self, key: Option<String>, cx: &mut Context<Self>) {
        if self.computer_locked() || self.on == key {
            return;
        }
        if let Some(key) = &key
            && !self.computers.iter().any(|row| row.computer.id == *key && !row.here && !row.away)
        {
            return;
        }
        self.on = key;
        self.browsing = None;
        cx.notify();
    }

    /// The picked computer's box: the window's own, or another's as this window reaches it.
    fn client(&self) -> Option<BoxClient> {
        match &self.on {
            None => Some(self.home.clone()),
            Some(key) => self.home.peer(key),
        }
    }

    /// The picked computer as the sheet names it: "this computer" for the one the window is on.
    fn computer_name(&self) -> String {
        match &self.on {
            None if self.home.here() => "this computer".to_owned(),
            None => self.computers.iter().find(|row| row.here).map(|row| row.computer.name.clone()).unwrap_or_else(|| "this computer".to_owned()),
            Some(key) => self.computers.iter().find(|row| row.computer.id == *key).map(|row| row.computer.name.clone()).unwrap_or_else(|| key.clone()),
        }
    }

    /// Add: this computer's folders through the system's picker (several at once), another's
    /// through its box's folder listing.
    pub fn add(&mut self, cx: &mut Context<Self>) {
        if self.on.is_none() && self.home.here() {
            let picked = cx.prompt_for_paths(gpui::PathPromptOptions { files: false, directories: true, multiple: true, prompt: Some("Add Folder".into()) });
            self._task = Some(cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(paths))) = picked.await else { return };
                this.update(cx, |this, cx| {
                    for path in paths {
                        this.add_folder(path.to_string_lossy().into_owned(), cx);
                    }
                })
                .ok();
            }));
        } else {
            self.browsing = Some(Browsing { path: "~".into(), back: None, folder: None, problem: None, _read: None });
            self.browse("~".into(), cx);
        }
    }

    /// Lists a folder as picked (once); the first named also names the project, where it has none.
    pub fn add_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let path = if path.len() > 1 { path.trim_end_matches('/').to_owned() } else { path };
        if path.is_empty() || self.folders.contains(&path) {
            return;
        }
        if self.folders.is_empty() && self.name.read(cx).text().trim().is_empty()
            && let Some(own) = path.rsplit('/').find(|part| !part.is_empty())
        {
            let own = own.to_owned();
            self.name.update(cx, |field, cx| field.set_text(own, cx));
        }
        self.folders.push(path);
        self.refused = None;
        cx.notify();
    }

    pub fn remove_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        self.folders.retain(|folder| folder != path);
        cx.notify();
    }

    /// Reads another computer's folder at `path` for the listing.
    pub fn browse(&mut self, path: String, cx: &mut Context<Self>) {
        let Some(client) = self.client() else {
            let problem = format!("{} can’t be reached now.", self.computer_name());
            if let Some(browsing) = self.browsing.as_mut() {
                browsing.problem = Some(problem);
            }
            cx.notify();
            return;
        };
        let Some(browsing) = self.browsing.as_mut() else { return };
        if let Some(previous) = browsing.folder.take() {
            browsing.back = Some(previous.path);
        }
        browsing.path = path.clone();
        browsing.problem = None;
        let take = move |this: &mut Self, read: Result<Folder, Result<kuvo_box::folders::Unreadable, kuvo_box::Error>>| {
            let Some(browsing) = this.browsing.as_mut().filter(|browsing| browsing.path == path) else { return };
            match read {
                Ok(folder) => {
                    browsing.back = folder.parent.clone().filter(|parent| *parent != folder.path);
                    browsing.path = folder.path.clone();
                    browsing.folder = Some(folder);
                }
                Err(Ok(why)) => browsing.problem = Some(why.message),
                Err(Err(error)) => browsing.problem = Some(kuvo_box::accounts::said(&error)),
            }
        };
        let asked = browsing.path.clone();
        if !self.live {
            let read = client.folders_in(&asked);
            take(self, read);
            cx.notify();
            return;
        }
        browsing._read = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { client.folders_in(&asked) }).await;
            this.update(cx, |this, cx| {
                take(this, read);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Whether Create can go: a name and at least one folder, and nothing on its way.
    pub fn ready(&self, cx: &App) -> bool {
        !self.creating && !self.folders.is_empty() && !self.name.read(cx).text().trim().is_empty()
    }

    /// Asks the picked computer's box to keep the project.
    pub fn create(&mut self, cx: &mut Context<Self>) {
        if !self.ready(cx) {
            return;
        }
        let Some(client) = self.client() else {
            self.refused = Some(format!("{} can’t be reached now.", self.computer_name()));
            cx.notify();
            return;
        };
        let name = self.name.read(cx).text().trim().to_owned();
        let (directory, folders) = (self.folders[0].clone(), self.folders[1..].to_vec());
        let after = |this: &mut Self, done: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            this.creating = false;
            match done {
                Ok(()) => cx.emit(CreateProjectEvent::Created),
                Err(error) => this.refused = Some(format!("The project wasn’t created: {}", kuvo_box::accounts::said(&error))),
            }
            cx.notify();
        };
        self.creating = true;
        self.refused = None;
        if !self.live {
            let done = client.make_project(&directory, Some(&name), &folders);
            after(self, done, cx);
            return;
        }
        self._task = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { client.make_project(&directory, Some(&name), &folders) }).await;
            this.update(cx, |this, cx| after(this, done, cx)).ok();
        }));
        cx.notify();
    }

    /// The menu of your computers: an away one says so and can't be picked.
    fn computers_menu(&self, cx: &mut Context<Self>) -> impl Fn(&mut Window, &mut App) -> Entity<Menu> + 'static {
        let rows: Vec<(Option<String>, String, bool)> = self
            .computers
            .iter()
            .map(|row| {
                let key = (!row.here).then(|| row.computer.id.clone());
                let name = if row.here && self.home.here() { "This computer".to_owned() } else { row.computer.name.clone() };
                (key, name, row.away)
            })
            .collect();
        let (this, picked) = (cx.entity().downgrade(), self.on.clone());
        move |_, cx| {
            let (rows, this, picked) = (rows.clone(), this.clone(), picked.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(240.)).header("Add folders on");
                for (key, name, away) in rows {
                    let this = this.clone();
                    let mut entry = MenuEntry::new(name).icon(IconName::Computer).checked(key == picked).disabled(away);
                    if away {
                        entry = entry.detail("Away");
                    }
                    menu = menu.entry(entry.on_select(move |_, cx| {
                        this.update(cx, |this, cx| this.pick_computer(key.clone(), cx)).ok();
                    }));
                }
                menu
            })
        }
    }

    /// "Add a folder on [this computer ▾]": the pick, locked (no chevron) while a folder is in.
    fn computer_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let name = self.computer_name();
        let picks = !self.computer_locked() && self.computers.len() > 1;
        let lead = if self.folders.is_empty() { "Add a folder on" } else { "More folders on" };
        let named: AnyElement = if picks {
            let trigger = div()
                .id("create-project-computer")
                .debug_selector(|| "create-project-computer".into())
                .flex()
                .items_center()
                .gap(space::S1)
                .px(space::S1)
                .rounded(radius::SMALL)
                .cursor_pointer()
                .hover(|s| s.bg(c.hover))
                .text_color(c.text)
                .child(name)
                .child(Icon::new(IconName::ChevronDown).size(IconSize::XSmall).color(c.text_muted));
            PopoverMenu::new("create-project-computers", trigger, self.computers_menu(cx)).with_handle(self.menu.clone()).into_any_element()
        } else {
            div().debug_selector(|| "create-project-computer-locked".into()).text_color(c.text).child(name).into_any_element()
        };
        div().flex().items_center().gap(space::S1).text_ui(TypeSize::Body).text_color(c.text_muted).child(lead).child(named).into_any_element()
    }

    fn folder_row(&self, ix: usize, path: &str, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let own = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path).to_owned();
        let removed = path.to_owned();
        let selector = format!("create-project-folder-{ix}");
        div()
            .debug_selector(move || selector)
            .flex()
            .items_center()
            .gap(space::S3)
            .px(space::S3)
            .py(space::S2)
            .when(ix > 0, |d| d.border_t_1().border_color(c.border))
            .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_ui(TypeSize::Body).text_color(c.text).child(own))
                    .child(div().truncate().text_ui(TypeSize::Caption).text_color(c.text_muted).child(path.to_owned())),
            )
            .child(div().flex_none().text_ui(TypeSize::Caption).text_color(c.text_faint).child(self.computer_name_for_row()))
            .child(
                div().debug_selector(move || format!("create-project-remove-{ix}")).child(
                    Button::icon_only(("create-project-remove", ix), IconName::Close, "Remove")
                        .ghost()
                        .size(ButtonSize::Small)
                        .disabled(self.creating)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_folder(&removed, cx))),
                ),
            )
            .into_any_element()
    }

    /// A row's computer, as the lists name computers ("This computer" for the window's own).
    fn computer_name_for_row(&self) -> String {
        let name = self.computer_name();
        if name == "this computer" { "This computer".to_owned() } else { name }
    }

    /// Another computer's folders, one folder at a time: up, the folders in it, and Add This Folder.
    fn browser(&self, browsing: &Browsing, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let up = browsing.folder.as_ref().and_then(|folder| folder.parent.clone().filter(|parent| *parent != folder.path)).or_else(|| browsing.back.clone());
        let mut up_button = Button::icon_only("create-project-parent", IconName::ArrowUp, "Parent folder").ghost().size(ButtonSize::Small).disabled(up.is_none());
        if let Some(parent) = up {
            up_button = up_button.on_click(cx.listener(move |this, _, _, cx| this.browse(parent.clone(), cx)));
        }
        let list: AnyElement = if let Some(problem) = &browsing.problem {
            kuvo_ui::Notice::said("create-project-problem", kuvo_ui::Tone::Error, problem.clone()).into_any_element()
        } else if let Some(folder) = &browsing.folder {
            if folder.folders.is_empty() {
                div().px(space::S3).py(space::S2).text_ui(TypeSize::Small).text_color(c.text_muted).child("No folders in here.").into_any_element()
            } else {
                let rows: Vec<AnyElement> = folder
                    .folders
                    .iter()
                    .enumerate()
                    .map(|(ix, named)| {
                        let path = named.path.clone();
                        let selector = format!("create-project-browse-{}", named.name);
                        div()
                            .id(("create-project-browse", ix))
                            .debug_selector(move || selector)
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            .px(space::S3)
                            .py(space::S1_5)
                            .when(ix > 0, |d| d.border_t_1().border_color(c.border))
                            .cursor_pointer()
                            .hover(|s| s.bg(c.hover))
                            .child(Icon::new(if named.repository { IconName::Branch } else { IconName::Folder }).size(IconSize::Nav).color(c.icon))
                            .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).text_color(c.text).child(named.name.clone()))
                            .child(Icon::new(IconName::ChevronRight).size(IconSize::Nav).color(c.text_faint))
                            .on_click(cx.listener(move |this, _, _, cx| this.browse(path.clone(), cx)))
                            .into_any_element()
                    })
                    .collect();
                div().id("create-project-browse-list").max_h(px(220.)).overflow_y_scroll().flex().flex_col().children(rows).into_any_element()
            }
        } else {
            kuvo_ui::small::LoadingLabel::new("create-project-reading", "Reading this folder…").compact().into_any_element()
        };
        let here = browsing.folder.as_ref().map(|folder| folder.path.clone());
        div()
            .debug_selector(|| "create-project-browser".into())
            .flex()
            .flex_col()
            .gap(space::S2)
            .p(space::S2)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(up_button)
                    .child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
                    .child(div().flex_1().min_w_0().truncate().text_ui(TypeSize::Small).medium().text_color(c.text).child(browsing.path.clone())),
            )
            .child(div().rounded(radius::NAV).border_1().border_color(c.border).bg(c.card).overflow_hidden().child(list))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .child(Button::new("create-project-browse-cancel", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        this.browsing = None;
                        cx.notify();
                    })))
                    .child(
                        div().debug_selector(|| "create-project-browse-add".into()).child(
                            Button::new("create-project-browse-add", "Add This Folder").size(ButtonSize::Small).disabled(here.is_none()).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(path) = here.clone() {
                                    this.browsing = None;
                                    this.add_folder(path, cx);
                                }
                            })),
                        ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for CreateProject {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_name) {
            window.focus(&self.name.focus_handle(cx), cx);
        }
        let c = cx.theme().colors.clone();
        let dim = crate::settings::page::dim(cx);
        let ready = self.ready(cx);
        let source: AnyElement = match &self.browsing {
            Some(browsing) => self.browser(browsing, cx),
            None => {
                let rows: Vec<AnyElement> = self.folders.clone().iter().enumerate().map(|(ix, path)| self.folder_row(ix, path, cx)).collect();
                div()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(space::S2)
                            .py(if self.folders.is_empty() { space::S6 } else { space::S3 })
                            .when(!self.folders.is_empty(), |d| d.border_t_1().border_color(c.border))
                            .child(self.computer_line(cx))
                            .child(
                                div().debug_selector(|| "create-project-add".into()).child(
                                    Button::new("create-project-add", "Add")
                                        .icon(IconName::Plus)
                                        .size(ButtonSize::Small)
                                        .disabled(self.creating)
                                        .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                                ),
                            ),
                    )
                    .into_any_element()
            }
        };
        let card = div()
            .id("create-project")
            .debug_selector(|| "create-project".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(CreateProjectEvent::Cancelled);
                }
            }))
            .w(px(520.))
            .max_w_full()
            .p(space::S6)
            .flex()
            .flex_col()
            .gap(space::S4)
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_ui(TypeSize::Title).medium().text_color(c.text).child("Create project"))
                    .child(Button::icon_only("create-project-close", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|_, _, _, cx| cx.emit(CreateProjectEvent::Cancelled)))),
            )
            .child(
                div()
                    .debug_selector(|| "create-project-name".into())
                    .flex()
                    .items_center()
                    .h(px(40.))
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border_strong)
                    .bg(c.surface)
                    .child(div().flex().flex_none().items_center().justify_center().w(px(40.)).h_full().border_r_1().border_color(c.border).child(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon)))
                    .child(div().flex_1().min_w_0().px(space::S3).child(self.name.clone())),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S2)
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Source folders"))
                    .child(div().debug_selector(|| "create-project-folders".into()).rounded(radius::NAV).border_1().border_color(c.border).bg(c.surface).overflow_hidden().child(source)),
            )
            .children(self.refused.clone().map(|refused| kuvo_ui::Notice::said("create-project-refused", kuvo_ui::Tone::Error, refused)))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .pt(space::S2)
                    .child(Button::new("create-project-cancel", "Cancel").ghost().on_click(cx.listener(|_, _, _, cx| cx.emit(CreateProjectEvent::Cancelled))))
                    .child(
                        div().debug_selector(|| "create-project-create".into()).child(
                            Button::new("create-project-create", "Create project").primary().disabled(!ready).loading(self.creating).on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                        ),
                    ),
            );
        div()
            .id("create-project-backdrop")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(space::S6)
            .bg(dim)
            .occlude()
            .child(div().id("create-project-motion").child(card).animate_in(Direction::FromTop, true))
    }
}
