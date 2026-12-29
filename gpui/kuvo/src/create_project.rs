//! New Project (the + in the sidebar, File › New Project…, Start in): a sheet with the project's name and
//! its source folders. A project is one computer's: a session runs on one computer, and its agent
//! works only in that computer's folders. So the computer is picked once ("Add a folder on
//! [this computer ▾]"), every folder is on it, and the pick stays put while any folder is listed.
//! This computer's folders come through the system's folder picker; another computer's through
//! its box's folder listing (`kuvo/folders`), with New Folder… to make one there. Create asks that
//! computer's box to keep it (`PUT kuvo/projects`): the first folder its `directory`, the others
//! its `folders`.

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    SharedString, Styled, Subscription, Task, Window, div, px,
};
use kuvo_box::BoxClient;
use kuvo_box::folders::Folder;
use kuvo_box::models::RunsOnComputer;
use kuvo_ui::motion::{Direction, MotionExt as _};
use kuvo_ui::text_field::{TextField, TextFieldEvent};
use kuvo_ui::{
    ActiveTheme, Card, Icon, IconName, IconSize, ListHeader, ListRow, PickerItem, PickerList, RowSpacing, StyledType, TypeSize,
    button::{Button, ButtonSize},
    card::CARD_SIDE,
    menu::{Menu, MenuEntry, PopoverMenu, PopoverMenuHandle},
    theme::space,
};

use crate::new_folder::{MakesFolders, NewFolder};

/// What the sheet tells the workspace: the project was made (its list is read again), by its key in
/// the lists, or not.
pub enum CreateProjectEvent {
    Created(String),
    Cancelled,
}

/// Another computer's folders, read one folder at a time through its box.
struct Browsing {
    path: String,
    back: Option<String>,
    folder: Option<Folder>,
    problem: Option<String>,
    /// Whether that computer makes a new folder by its name, as its box said when this was read.
    makes: bool,
    /// What's being asked of it: the folder read, or a new one made in it.
    _asked: Option<Task<()>>,
}

impl Browsing {
    /// Whether a new folder can be made in the one shown: it's read, and its computer makes them.
    fn offers_new(&self) -> bool {
        self.makes && self.folder.is_some() && self.problem.is_none()
    }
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
    /// New Folder… open in the folder shown.
    new_folder: Option<NewFolder>,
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

impl MakesFolders for CreateProject {
    fn new_folder(&mut self) -> &mut Option<NewFolder> {
        &mut self.new_folder
    }

    /// Made, the folder is opened, ready for Add This Folder.
    fn make_new_folder(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self.browsing.as_ref().and_then(|browsing| browsing.folder.as_ref()).map(|folder| folder.path.clone()) else { return };
        let Some((asked, name)) = self.new_folder.as_mut().and_then(|new| Some((new.id(), new.ask(cx)?))) else { return };
        let after = move |this: &mut Self, made: Result<String, String>, cx: &mut Context<Self>| {
            // (Given up, or another folder opened meanwhile: nothing to open.)
            let Some(new) = this.new_folder.as_mut().filter(|new| new.id() == asked) else { return };
            match made {
                Ok(path) => this.browse(path, cx),
                Err(why) => new.refused(why),
            }
            cx.notify();
        };
        let Some(client) = self.client() else {
            let why = format!("{} can’t be reached now.", self.computer_name());
            after(self, Err(why), cx);
            return;
        };
        let make = move || client.make_folder(&folder, &name).map_err(|error| kuvo_box::accounts::said(&error));
        if !self.live {
            after(self, make(), cx);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let made = cx.background_executor().spawn(async move { make() }).await;
            this.update(cx, |this, cx| after(this, made, cx)).ok();
        });
        if let Some(browsing) = self.browsing.as_mut() {
            browsing._asked = Some(task);
        }
        cx.notify();
    }

    fn close_new_folder(&mut self, cx: &mut Context<Self>) {
        // (The keyboard goes back to the project's name, so Escape still closes the sheet.)
        self.focus_name |= self.new_folder.take().is_some();
        cx.notify();
    }
}

impl CreateProject {
    pub fn new(home: BoxClient, live: bool, computers: Vec<RunsOnComputer>, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new(cx).within("New Project").placeholder("Project name").in_frame());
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
            new_folder: None,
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
    pub(crate) fn computer_locked(&self) -> bool {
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
            self.browsing = Some(Browsing { path: "~".into(), back: None, folder: None, problem: None, makes: false, _asked: None });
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

    pub(crate) fn remove_folder(&mut self, path: &str, cx: &mut Context<Self>) {
        self.folders.retain(|folder| folder != path);
        cx.notify();
    }

    /// Reads another computer's folder at `path` for the listing.
    pub fn browse(&mut self, path: String, cx: &mut Context<Self>) {
        self.close_new_folder(cx);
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
        let take = move |this: &mut Self, (read, makes): (Result<Folder, Result<kuvo_box::folders::Unreadable, kuvo_box::Error>>, bool)| {
            let Some(browsing) = this.browsing.as_mut().filter(|browsing| browsing.path == path) else { return };
            browsing.makes = makes;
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
        // (Whether it makes folders is what its box said as this was read.)
        let read = move || (client.folders_in(&asked), client.makes_folders());
        if !self.live {
            take(self, read());
            cx.notify();
            return;
        }
        browsing._asked = Some(cx.spawn(async move |this, cx| {
            let read = cx.background_executor().spawn(async move { read() }).await;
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
        let key = match &self.on {
            Some(on) => format!("{on}:{directory}"),
            None => directory.clone(),
        };
        let after = move |this: &mut Self, done: kuvo_box::Result<()>, cx: &mut Context<Self>| {
            this.creating = false;
            match done {
                Ok(()) => cx.emit(CreateProjectEvent::Created(key)),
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
        let (this, picked, home) = (cx.entity().downgrade(), self.on.clone(), self.home.clone());
        move |_, cx| {
            let (rows, this, picked, home) = (rows.clone(), this.clone(), picked.clone(), home.clone());
            cx.new(|cx| {
                let mut menu = Menu::new(cx).width(px(240.)).header("Add folders on");
                for (key, name, away) in rows {
                    let this = this.clone();
                    let mut entry = MenuEntry::new(name).icon(crate::computers::icon_of(&home, key.as_deref())).checked(key == picked).disabled(away);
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
            let trigger = kuvo_ui::Dropdown::new("create-project-computer", name).quiet().open(self.menu.is_open());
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
        let row = ListRow::new(SharedString::from(selector.clone()), own)
            .selector(selector)
            .spacing(RowSpacing::Dense)
            .start_slot(Icon::new(IconName::Folder).size(IconSize::Nav).color(c.icon))
            .description_element(kuvo_ui::PathLine::new(path.to_owned()))
            .end_slot(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(self.computer_name_for_row()))
            .end_slot(
                div().debug_selector(move || format!("create-project-remove-{ix}")).child(
                    Button::icon_only(("create-project-remove", ix), IconName::Close, "Remove")
                        .ghost()
                        .size(ButtonSize::Small)
                        .disabled(self.creating)
                        .on_click(cx.listener(move |this, _, _, cx| this.remove_folder(&removed, cx))),
                ),
            );
        div().px(CARD_SIDE).child(row).into_any_element()
    }

    /// A row's computer, as the lists name computers ("This computer" for the window's own).
    fn computer_name_for_row(&self) -> String {
        let name = self.computer_name();
        if name == "this computer" { "This computer".to_owned() } else { name }
    }

    /// New Folder…, in the folder shown: a name typed in place.
    pub fn open_new_folder(&mut self, cx: &mut Context<Self>) {
        self.new_folder = Some(NewFolder::new(cx));
        cx.notify();
    }

    /// Another computer's folders, one folder at a time: up, the folders in it, New Folder…
    /// (`new_folder`: its row, while it's open) and Add This Folder.
    fn browser(&self, browsing: &Browsing, new_folder: Option<AnyElement>, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let up = browsing.folder.as_ref().and_then(|folder| folder.parent.clone().filter(|parent| *parent != folder.path)).or_else(|| browsing.back.clone());
        let mut up_button = Button::icon_only("create-project-parent", IconName::ArrowUp, "Parent folder").ghost().size(ButtonSize::Small).disabled(up.is_none());
        if let Some(parent) = up {
            up_button = up_button.on_click(cx.listener(move |this, _, _, cx| this.browse(parent.clone(), cx)));
        }
        // The folders in it, a pick list in the sheet: each opens the next folder down.
        let list = PickerList::new("create-project-browse-list").inline().max_height(px(220.));
        let list = if let Some(problem) = &browsing.problem {
            let path = browsing.path.clone();
            kuvo_ui::CouldntLoad::new("create-project-browse-list-failed", problem.clone())
                .on_retry(cx.listener(move |this, _, _, cx| this.browse(path.clone(), cx))).dense().into_any_element()
        } else if let Some(folder) = &browsing.folder {
            list.items(folder.folders.iter().map(|named| {
                let path = named.path.clone();
                PickerItem::new(format!("create-project-browse-{}", named.name), named.name.clone())
                    .leading_icon(if named.repository { IconName::Branch } else { IconName::Folder })
                    .trailing(kuvo_ui::OpensMark::new())
                    .on_click(cx.listener(move |this, _, _, cx| this.browse(path.clone(), cx)))
            }))
            .empty("No folders in here.").into_any_element()
        } else {
            list.loading("Reading this folder…").into_any_element()
        };
        let here = browsing.folder.as_ref().map(|folder| folder.path.clone());
        let new_button = (browsing.offers_new() && new_folder.is_none())
            .then(|| Button::new("create-project-folder-new", "New Folder…").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.open_new_folder(cx))));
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
                    .child(div().flex_1().min_w_0().child(kuvo_ui::PathLine::new(browsing.path.clone()).strong())),
            )
            .children(new_folder)
            .child(list)
            .child(
                div()
                    .flex()
                    .gap(space::S2)
                    .children(new_button)
                    .child(div().flex_1())
                    .child(Button::new("create-project-browse-cancel", "Cancel").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        this.browsing = None;
                        this.close_new_folder(cx);
                    })))
                    .child(
                        div().debug_selector(|| "create-project-browse-add".into()).child(
                            Button::new("create-project-browse-add", "Add This Folder").size(ButtonSize::Small).disabled(here.is_none()).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(path) = here.clone() {
                                    this.browsing = None;
                                    this.close_new_folder(cx);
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
        let ready = self.ready(cx);
        let offers_new = self.browsing.as_ref().is_some_and(Browsing::offers_new);
        let new_folder = self.new_folder.as_mut().filter(|_| offers_new).map(|new| new.row("create-project-new-folder", window, cx));
        // Its source folders' card: each folder a row, then where more are added; or, browsing
        // another computer's folders, the browser in their place.
        let source: Vec<AnyElement> = match &self.browsing {
            Some(browsing) => vec![self.browser(browsing, new_folder, cx)],
            None => {
                let mut parts: Vec<AnyElement> = self.folders.clone().iter().enumerate().map(|(ix, path)| self.folder_row(ix, path, cx)).collect();
                parts.push(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(space::S2)
                        .py(if self.folders.is_empty() { space::S6 } else { space::S3 })
                        .child(self.computer_line(cx))
                        .child(
                            div().debug_selector(|| "create-project-add".into()).child(
                                Button::new("create-project-add", "Add")
                                    .icon(IconName::Plus)
                                    .size(ButtonSize::Small)
                                    .disabled(self.creating)
                                    .on_click(cx.listener(|this, _, _, cx| this.add(cx))),
                            ),
                        )
                        .into_any_element(),
                );
                parts
            }
        };
        let card = kuvo_ui::Modal::new("create-project", "New Project")
            .bars()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(CreateProjectEvent::Cancelled);
                }
            }))
            .w(px(520.))
            .max_h(window.viewport_size().height - px(96.))
            .child(kuvo_ui::TextInput::new(&self.name).selector("create-project-name").icon(IconName::Folder, cx))
            .child(Card::new().flush().header(ListHeader::new("create-project-folders-heading", "Source Folders")).selector("create-project-folders").children(source))
            .children(self.refused.clone().map(|refused| kuvo_ui::Notice::said("create-project-refused", kuvo_ui::Tone::Error, refused)))
            .button(Button::new("create-project-cancel", "Cancel").on_click(cx.listener(|_, _, _, cx| cx.emit(CreateProjectEvent::Cancelled))))
            .button(
                div().debug_selector(|| "create-project-create".into()).child(
                    Button::new("create-project-create", "Create Project").primary().disabled(!ready).loading(self.creating).on_click(cx.listener(|this, _, _, cx| this.create(cx))),
                ),
            );
        crate::overlay::sheet("create-project-backdrop", div().id("create-project-motion").occlude().child(card).animate_in(Direction::FromTop, true), crate::overlay::closing(cx, |_: &mut Self, _, cx| cx.emit(CreateProjectEvent::Cancelled)), cx)
    }
}
