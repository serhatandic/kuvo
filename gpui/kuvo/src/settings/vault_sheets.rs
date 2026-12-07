//! The Vault's own sheets, on the computer whose Vault it is (docs/architecture/vault-08.md,
//! `vault.import` and `vault.backup`): importing sign-ins from a password manager's export, backing
//! the vault up to one password-protected file, and restoring one. Each step replaces the one
//! before in the same sheet; closing it at any step forgets what was read or opened. The files are
//! read and written by the box on this computer; what's refused is said in the box's words.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable as _, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::vault::{Added, Answered, Opened, Read, Said, Saved};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, StyledType, TextField, TextFieldEvent, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu},
    small::{Checkbox, spinner},
    theme::{radius, space},
};
use serde_json::{Value, json};

/// Which of the Vault's sheets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Import,
    Backup,
    Restore,
}

impl Which {
    pub fn of(name: &str) -> Option<Which> {
        match name {
            "vault-import" => Some(Which::Import),
            "vault-backup" => Some(Which::Backup),
            "vault-restore" => Some(Which::Restore),
            _ => None,
        }
    }
}

/// Who may use what's imported, as the add sheets offer it: My Bots, nobody for now, or one bot.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Bots {
    /// Each bot, by id and name.
    pub bots: Vec<(String, String)>,
}

pub enum VaultSheetEvent {
    /// Closed: what it read or opened is forgotten.
    Closed,
    /// The vault changed (items added, a backup made): the page is read again.
    Changed,
}

/// The apps whose exports work, as the first step names them.
const WORKS_WITH: [&str; 4] = ["1Password (.1pux, .csv)", "Bitwarden (.json, .csv)", "Vaultwarden (.json, .csv)", "Proton Pass (.json, .zip)"];

enum Step {
    Choose { problem: Option<String> },
    Reading { file: String },
    Encrypted { said: Said },
    Pick(Box<Picking>),
    Imported(Box<Imported>),
    Password(Box<Passwords>),
    Saved { saved: Saved },
    Restore(Box<Restoring>),
    Preview(Box<Previewed>),
    Restored { added: Added },
}

struct Picking {
    read: Read,
    file: String,
    path: String,
    picked: BTreeSet<String>,
    search: Entity<TextField>,
    /// `bots`, `nobody`, or a bot's id.
    who: String,
    ask_first: bool,
    adding: bool,
    problem: Option<String>,
}

struct Imported {
    added: Added,
    file: String,
    path: String,
    open: bool,
    /// Moved to the Trash, or why it couldn't be.
    trashed: Option<Result<(), String>>,
}

struct Passwords {
    password: Entity<TextField>,
    confirm: Entity<TextField>,
    problem: Option<String>,
    mismatch: bool,
    saving: bool,
    /// What was typed when it was last tried: what's said of it goes once that changes.
    tried: (String, String),
}

struct Restoring {
    path: String,
    file: String,
    folder: String,
    size: u64,
    password: Entity<TextField>,
    wrong: Option<String>,
    opening: bool,
    tried: String,
}

struct Previewed {
    file: String,
    opened: Opened,
    restoring: bool,
    problem: Option<String>,
}

pub struct VaultSheet {
    client: BoxClient,
    live: bool,
    step: Step,
    bots: Bots,
    /// "this Mac", or "this computer".
    here: &'static str,
    focus: FocusHandle,
    wants_focus: bool,
    work: Option<Task<()>>,
    subscriptions: Vec<Subscription>,
    /// The password fields show what's typed (one eye shows both of Back Up's).
    revealed: bool,
}

impl EventEmitter<VaultSheetEvent> for VaultSheet {}

/// A size in bytes as people read it.
fn size_words(bytes: u64) -> String {
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", (bytes as f64 / 100.0).round() / 10.0),
        _ => format!("{} MB", (bytes as f64 / 100_000.0).round() / 10.0),
    }
}

fn plural(count: u64, one: &str, many: &str) -> String {
    if count == 1 { format!("1 {one}") } else { format!("{count} {many}") }
}

/// A file's name, and the name of the folder it's in.
fn named(path: &str) -> (String, String) {
    let path = Path::new(path);
    let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    let folder = path.parent().and_then(Path::file_name).map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    (name, folder)
}

/// The export file moved to the Trash, where this computer has one this app can reach.
fn to_trash(path: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use objc2_foundation::{NSFileManager, NSString, NSURL};
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        let manager = NSFileManager::defaultManager();
        return manager.trashItemAtURL_resultingItemURL_error(&url, None).map_err(|error| error.localizedDescription().to_string());
    }
    #[allow(unreachable_code)]
    {
        let _ = path;
        Err("This computer has no Trash Kuvo can use.".into())
    }
}

impl VaultSheet {
    pub fn new(client: BoxClient, live: bool, which: Which, bots: Bots, cx: &mut Context<Self>) -> VaultSheet {
        let here = if cfg!(target_os = "macos") { "this Mac" } else { "this computer" };
        let mut sheet = VaultSheet { client, live, step: Step::Choose { problem: None }, bots, here, focus: cx.focus_handle(), wants_focus: true, work: None, subscriptions: Vec::new(), revealed: false };
        if which == Which::Backup {
            sheet.step = Step::Password(Box::new(sheet.passwords(cx)));
        }
        sheet
    }

    fn field(&mut self, placeholder: &str, masked: bool, cx: &mut Context<Self>) -> Entity<TextField> {
        let entity = cx.new(|cx| {
            let field = TextField::new(cx).bare().tab_stop().placeholder(placeholder.to_owned());
            // (Its dots, and what's shown, as the key field's.)
            if masked { field.masked().mono() } else { field }
        });
        self.subscriptions.push(cx.subscribe(&entity, |this: &mut VaultSheet, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => this.typed(cx),
            TextFieldEvent::Submit(_) => this.go(cx),
            TextFieldEvent::Cancel => this.close(cx),
        }));
        entity
    }

    fn passwords(&mut self, cx: &mut Context<Self>) -> Passwords {
        Passwords { password: self.field("", true, cx), confirm: self.field("", true, cx), problem: None, mismatch: false, saving: false, tried: Default::default() }
    }

    /// What its steps run: in the background, or at once in tests and shots.
    fn spawn<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        if !self.live {
            let done = work();
            then(self, done, cx);
            cx.notify();
            return;
        }
        self.work = Some(cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { work() }).await;
            this.update(cx, |this, cx| {
                then(this, done, cx);
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Something typed: what was said of it goes.
    fn typed(&mut self, cx: &mut Context<Self>) {
        match &mut self.step {
            Step::Password(passwords) => {
                let now = (passwords.password.read(cx).text().to_owned(), passwords.confirm.read(cx).text().to_owned());
                if now != passwords.tried {
                    passwords.problem = None;
                    // (Said as soon as the second can't become the first.)
                    passwords.mismatch = !now.1.is_empty() && !now.0.starts_with(&now.1);
                }
            }
            Step::Restore(restoring) => {
                if restoring.password.read(cx).text() != restoring.tried {
                    restoring.wrong = None;
                }
            }
            _ => {}
        }
        cx.notify();
    }

    /// Closed (Cancel, Escape, the X): what was read or opened is forgotten at once.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        match &self.step {
            Step::Pick(picking) => {
                let token = picking.read.token.clone();
                self.forget(move || client.forget_export(&token).ok());
            }
            Step::Preview(previewed) => {
                let token = previewed.opened.token.clone();
                self.forget(move || client.forget_backup(&token).ok());
            }
            _ => {}
        }
        cx.emit(VaultSheetEvent::Closed);
    }

    /// A click outside it: it goes only at a step with nothing typed or picked in it.
    pub fn dismissed(&mut self, cx: &mut Context<Self>) {
        let keeps = match &self.step {
            Step::Pick(picking) => !picking.picked.is_empty() || !picking.search.read(cx).text().is_empty(),
            Step::Password(passwords) => !passwords.password.read(cx).text().is_empty() || !passwords.confirm.read(cx).text().is_empty(),
            Step::Restore(restoring) => !restoring.password.read(cx).text().is_empty(),
            Step::Preview(_) | Step::Reading { .. } => true,
            _ => false,
        };
        if !keeps {
            self.close(cx);
        }
    }

    fn forget(&self, work: impl FnOnce() -> Option<()> + Send + 'static) {
        if self.live {
            std::thread::spawn(work);
        } else {
            work();
        }
    }

    /// Return: the step's own button.
    fn go(&mut self, cx: &mut Context<Self>) {
        match &self.step {
            Step::Pick(_) => self.add(cx),
            Step::Password(_) => self.save(cx),
            Step::Restore(_) => self.open_backup(cx),
            Step::Preview(_) => self.restore(cx),
            _ => {}
        }
    }

    // MARK: Import

    pub fn choose_export(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
        self.work = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| this.read_export(path, cx)).ok();
        }));
    }

    /// The export at `path` read by the box (a file chosen or dropped).
    pub fn read_export(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let path = path.to_string_lossy().into_owned();
        let (file, _) = named(&path);
        self.step = Step::Reading { file: file.clone() };
        let client = self.client.clone();
        let asked = path.clone();
        self.spawn(move || client.read_export(&asked), move |this, done, cx| {
            this.step = match done {
                Ok(Ok(read)) => {
                    let search = this.field(&format!("Search {}…", plural(read.items.len() as u64, "sign-in", "sign-ins")), false, cx);
                    this.wants_focus = true;
                    Step::Pick(Box::new(Picking { read, file, path, picked: BTreeSet::new(), search, who: "bots".into(), ask_first: false, adding: false, problem: None }))
                }
                Ok(Err(said)) if said.code.as_deref() == Some("encrypted_export") => Step::Encrypted { said },
                Ok(Err(said)) => Step::Choose { problem: Some(said.message) },
                Err(error) => Step::Choose { problem: Some(kuvo_box::accounts::said(&error)) },
            };
        }, cx);
    }

    /// A sign-in ticked or not (an already saved one can't be).
    pub fn tick(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Step::Pick(picking) = &mut self.step
            && picking.read.items.iter().any(|item| item.id == id && !item.already_in_vault)
            && !picking.picked.remove(id)
        {
            picking.picked.insert(id.to_owned());
        }
        cx.notify();
    }

    /// Who may use what's imported: `bots`, `nobody` or a bot's id.
    pub fn pick_who(&mut self, who: &str, cx: &mut Context<Self>) {
        if let Step::Pick(picking) = &mut self.step {
            picking.who = who.to_owned();
        }
        cx.notify();
    }

    fn add(&mut self, cx: &mut Context<Self>) {
        let Step::Pick(picking) = &mut self.step else { return };
        if picking.picked.is_empty() || picking.adding {
            return;
        }
        picking.adding = true;
        picking.problem = None;
        let who = match picking.who.as_str() {
            "bots" => None,
            "nobody" => Some(json!([])),
            bot => Some(json!([{ "bot": bot }])),
        };
        let (client, token, ids, ask_first) = (self.client.clone(), picking.read.token.clone(), picking.picked.iter().cloned().collect::<Vec<_>>(), picking.ask_first);
        self.spawn(move || client.add_from_export(&token, &ids, who, ask_first), |this, done: Answered<Added>, cx| {
            let Step::Pick(picking) = &mut this.step else { return };
            picking.adding = false;
            match done {
                Ok(Ok(added)) => {
                    if !added.added.is_empty() {
                        cx.emit(VaultSheetEvent::Changed);
                    }
                    let (file, path) = (picking.file.clone(), picking.path.clone());
                    this.step = Step::Imported(Box::new(Imported { added, file, path, open: true, trashed: None }));
                }
                Ok(Err(said)) => picking.problem = Some(said.message),
                Err(error) => picking.problem = Some(kuvo_box::accounts::said(&error)),
            }
        }, cx);
    }

    pub fn trash_export(&mut self, cx: &mut Context<Self>) {
        let Step::Imported(imported) = &mut self.step else { return };
        imported.trashed = Some(to_trash(&imported.path));
        cx.notify();
    }

    // MARK: Backup

    /// Whether Save Backup… can be pressed: both typed, the same, and not saving already.
    fn can_save(passwords: &Passwords, cx: &App) -> bool {
        let (password, confirm) = (passwords.password.read(cx).text(), passwords.confirm.read(cx).text());
        !password.is_empty() && password == confirm && !passwords.saving
    }

    /// The password fields' eye: what's typed shown, or hidden again.
    pub fn show_or_hide(&mut self, cx: &mut Context<Self>) {
        self.revealed = !self.revealed;
        let fields = match &self.step {
            Step::Password(passwords) => vec![passwords.password.clone(), passwords.confirm.clone()],
            Step::Restore(restoring) => vec![restoring.password.clone()],
            _ => Vec::new(),
        };
        for field in fields {
            field.update(cx, |field, cx| field.set_masked(!self.revealed, cx));
        }
        cx.notify();
    }

    fn eye(&self, cx: &mut Context<Self>) -> AnyElement {
        let (icon, label) = if self.revealed { (IconName::EyeOff, "Hide") } else { (IconName::Eye, "Show") };
        Button::icon_only("vault-password-show", icon, label).ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.show_or_hide(cx))).into_any_element()
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Step::Password(passwords) = &mut self.step else { return };
        let (password, confirm) = (passwords.password.read(cx).text().to_owned(), passwords.confirm.read(cx).text().to_owned());
        if password.is_empty() || confirm.is_empty() || passwords.saving {
            return;
        }
        passwords.tried = (password.clone(), confirm.clone());
        if password != confirm {
            passwords.mismatch = true;
            cx.notify();
            return;
        }
        let now = crate::time::now_ms();
        let today = crate::time::day(now, crate::pasted::utc_offset((now / 1000.) as i64), 0);
        let documents = dirs_documents();
        let picked = cx.prompt_for_new_path(&documents, Some(&format!("kuvo-vault-{today}.kuvobackup")));
        self.work = Some(cx.spawn(async move |this, cx| {
            // (Cancelled there: the sheet stays as it was.)
            let Ok(Ok(Some(path))) = picked.await else { return };
            this.update(cx, |this, cx| this.save_at(path, password, cx)).ok();
        }));
    }

    /// The backup written at `path` with `password` (the save window's, or a test's).
    pub fn save_at(&mut self, path: PathBuf, password: String, cx: &mut Context<Self>) {
        let Step::Password(passwords) = &mut self.step else { return };
        passwords.saving = true;
        let client = self.client.clone();
        let path = path.to_string_lossy().into_owned();
        self.spawn(move || client.back_up_vault(&path, &password), |this, done: Answered<Saved>, cx| {
            let Step::Password(passwords) = &mut this.step else { return };
            passwords.saving = false;
            match done {
                Ok(Ok(saved)) => {
                    cx.emit(VaultSheetEvent::Changed);
                    this.step = Step::Saved { saved };
                }
                Ok(Err(said)) => passwords.problem = Some(said.message),
                Err(error) => passwords.problem = Some(kuvo_box::accounts::said(&error)),
            }
        }, cx);
    }

    // MARK: Restore

    pub fn choose_backup(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: Some("Choose".into()) });
        self.work = Some(cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            this.update(cx, |this, cx| this.chose_backup(path, cx)).ok();
        }));
    }

    /// A backup file chosen: its password next.
    pub fn chose_backup(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or_default();
        let path = path.to_string_lossy().into_owned();
        let (file, folder) = named(&path);
        let password = match &self.step {
            Step::Restore(restoring) => restoring.password.clone(),
            _ => self.field("", true, cx),
        };
        self.step = Step::Restore(Box::new(Restoring { path, file, folder, size, password, wrong: None, opening: false, tried: String::new() }));
        self.wants_focus = true;
        cx.notify();
    }

    fn open_backup(&mut self, cx: &mut Context<Self>) {
        let Step::Restore(restoring) = &mut self.step else { return };
        let password = restoring.password.read(cx).text().to_owned();
        if password.is_empty() || restoring.opening {
            return;
        }
        restoring.opening = true;
        restoring.tried = password.clone();
        let (client, path) = (self.client.clone(), restoring.path.clone());
        self.spawn(move || client.open_backup(&path, &password), |this, done: Answered<Opened>, cx| {
            let Step::Restore(restoring) = &mut this.step else { return };
            restoring.opening = false;
            match done {
                Ok(Ok(opened)) => {
                    let file = restoring.file.clone();
                    this.step = Step::Preview(Box::new(Previewed { file, opened, restoring: false, problem: None }));
                }
                // (Wrong: said under the field; the file stays chosen.)
                Ok(Err(said)) => restoring.wrong = Some(said.message),
                Err(error) => restoring.wrong = Some(kuvo_box::accounts::said(&error)),
            }
            let _ = cx;
        }, cx);
    }

    fn restore(&mut self, cx: &mut Context<Self>) {
        let Step::Preview(previewed) = &mut self.step else { return };
        if previewed.restoring {
            return;
        }
        previewed.restoring = true;
        let (client, token) = (self.client.clone(), previewed.opened.token.clone());
        self.spawn(move || client.restore_backup(&token), |this, done: Answered<Added>, cx| {
            let Step::Preview(previewed) = &mut this.step else { return };
            previewed.restoring = false;
            match done {
                Ok(Ok(added)) => {
                    cx.emit(VaultSheetEvent::Changed);
                    this.step = Step::Restored { added };
                }
                Ok(Err(said)) => previewed.problem = Some(said.message),
                Err(error) => previewed.problem = Some(kuvo_box::accounts::said(&error)),
            }
        }, cx);
    }

    /// What's typed in a step's field (tests and shots).
    pub fn type_in(&mut self, field: &str, text: &str, cx: &mut Context<Self>) {
        let entity = match (&self.step, field) {
            (Step::Password(passwords), "password") => Some(passwords.password.clone()),
            (Step::Password(passwords), "confirm") => Some(passwords.confirm.clone()),
            (Step::Restore(restoring), "password") => Some(restoring.password.clone()),
            (Step::Pick(picking), "search") => Some(picking.search.clone()),
            _ => None,
        };
        if let Some(entity) = entity {
            entity.update(cx, |field, cx| field.set_text(text, cx));
        }
    }

    /// Its step's button pressed (tests and shots).
    pub fn press(&mut self, cx: &mut Context<Self>) {
        self.go(cx);
    }

    /// The step it's at, by name (tests).
    pub fn step_name(&self) -> &'static str {
        match self.step {
            Step::Choose { .. } => "choose",
            Step::Reading { .. } => "reading",
            Step::Encrypted { .. } => "encrypted",
            Step::Pick(_) => "pick",
            Step::Imported(_) => "imported",
            Step::Password(_) => "password",
            Step::Saved { .. } => "saved",
            Step::Restore(_) => "restore",
            Step::Preview(_) => "preview",
            Step::Restored { .. } => "restored",
        }
    }

    /// What it says is wrong now, where it says something (tests).
    pub fn problem(&self) -> Option<String> {
        match &self.step {
            Step::Choose { problem } => problem.clone(),
            Step::Encrypted { said } => Some(said.message.clone()),
            Step::Pick(picking) => picking.problem.clone(),
            Step::Password(passwords) => passwords.problem.clone().or_else(|| passwords.mismatch.then(|| MISMATCH.to_owned())),
            Step::Restore(restoring) => restoring.wrong.clone(),
            Step::Preview(previewed) => previewed.problem.clone(),
            _ => None,
        }
    }
}

const MISMATCH: &str = "The two passwords aren’t the same.";

/// Where a backup is suggested: Documents, else home.
fn dirs_documents() -> PathBuf {
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let documents = home.join("Documents");
    if documents.is_dir() { documents } else { home }
}

// MARK: Drawing

impl VaultSheet {
    fn title(&self) -> String {
        match &self.step {
            Step::Choose { .. } | Step::Reading { .. } => "Import from a Password Manager".into(),
            Step::Encrypted { said } => format!("This {} export is encrypted", said.source_name.clone().unwrap_or_else(|| "password manager".into())),
            Step::Pick(_) => "Choose Sign-ins to Add".into(),
            Step::Imported(imported) => match imported.added.added.len() as u64 {
                0 => "No items added".into(),
                count => format!("{} added", plural(count, "item", "items")),
            },
            Step::Password(_) => "Back Up the Vault".into(),
            Step::Saved { .. } => "Backup saved".into(),
            Step::Restore(_) | Step::Preview(_) => "Restore a Backup".into(),
            Step::Restored { added } => match added.added.len() as u64 {
                0 => "No items added".into(),
                count => format!("{} added", plural(count, "item", "items")),
            },
        }
    }

    /// The title's mark: a check once it's done, a warning where it can't go on.
    fn mark(&self, cx: &App) -> Option<AnyElement> {
        let c = &cx.theme().colors;
        match &self.step {
            Step::Imported(imported) if !imported.added.added.is_empty() => Some(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
            Step::Saved { .. } => Some(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
            Step::Restored { added } if !added.added.is_empty() => Some(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
            Step::Encrypted { .. } => Some(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element()),
            _ => None,
        }
    }

    fn line(&self) -> Option<String> {
        match &self.step {
            Step::Choose { .. } | Step::Reading { .. } => Some("You’ll choose which sign-ins to add on the next step.".into()),
            Step::Pick(picking) => {
                let mut line = format!("{} in {}", plural(picking.read.items.len() as u64, "sign-in", "sign-ins"), picking.file);
                let left = picking.read.skipped.cards + picking.read.skipped.identities;
                if left > 0 {
                    line.push_str(&format!(" · {left} cards and identities left out"));
                }
                Some(line)
            }
            Step::Password(_) => Some(format!("Includes your saved items and the ones only on {}. Integration tokens aren’t included.", self.here)),
            _ => None,
        }
    }

    fn problem_drawn(id: &'static str, words: String, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || id.into())
            .flex()
            .items_start()
            .gap(space::S2)
            .text_ui(TypeSize::Small)
            .text_color(c.text)
            .child(div().pt(px(2.)).child(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.danger)))
            .child(div().flex_1().min_w_0().child(words))
            .into_any_element()
    }

    /// A file as a card: its icon, its name, what's said of it, and a button.
    fn file_card(id: &'static str, icon: IconName, name: String, line: String, button: Option<AnyElement>, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || id.into())
            .flex()
            .items_center()
            .gap(space::S3)
            .p(space::S3)
            .rounded(radius::POPOVER)
            .border_1()
            .border_color(c.border)
            .bg(c.sunken)
            .child(div().flex().flex_none().items_center().justify_center().size(px(32.)).rounded(radius::NAV).bg(c.card).border_1().border_color(c.border).child(Icon::new(icon).size(IconSize::Nav).color(c.icon)))
            .child(div().flex_1().min_w_0().flex().flex_col().gap(px(2.)).child(div().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(name)).child(div().truncate().text_ui(TypeSize::Small).text_color(c.text_muted).child(line)))
            .children(button)
            .into_any_element()
    }

    /// A quiet box of words set apart: its heading, and what it says.
    fn aside(id: &'static str, title: String, line: AnyElement, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || id.into())
            .p(space::S4)
            .rounded(radius::POPOVER)
            .border_1()
            .border_color(c.border)
            .bg(c.sunken)
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
            .child(line)
            .into_any_element()
    }

    fn password_frame(id: String, field: Entity<TextField>, warning: bool, cx: &App) -> AnyElement {
        let c = &cx.theme().colors;
        div()
            .debug_selector(move || id)
            .w_full()
            .h(px(32.))
            .px(space::S3)
            .flex()
            .items_center()
            .rounded(radius::NAV)
            .border_1()
            .border_color(if warning { c.danger } else { c.border_strong })
            .bg(c.card)
            .child(div().flex_1().min_w_0().child(field))
            .into_any_element()
    }

    /// A password field with the eye beside it, as the key field has it.
    fn with_eye(frame: AnyElement, eye: Option<AnyElement>) -> AnyElement {
        div().flex().items_center().gap(space::S2).child(div().flex_1().min_w_0().child(frame)).children(eye).into_any_element()
    }

    fn body(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let muted = |words: String| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element();
        match &self.step {
            Step::Choose { problem } => {
                let chips = WORKS_WITH.iter().map(|app| div().px(space::S2).py(px(3.)).rounded(radius::PILL).border_1().border_color(c.border).bg(c.card).text_ui(TypeSize::Small).text_color(c.text_muted).child(*app));
                let drop = div()
                    .id("vault-import-drop")
                    .debug_selector(|| "vault-import-drop".into())
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(space::S2)
                    .py(space::S6)
                    .px(space::S4)
                    .rounded(radius::POPOVER)
                    .border_1()
                    .border_dashed()
                    .border_color(c.border_strong)
                    .bg(c.sunken)
                    .drag_over::<ExternalPaths>(move |s, _, _, _| s.border_color(c.accent).bg(c.hover))
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        if let Some(path) = paths.paths().first().cloned() {
                            this.read_export(path, cx);
                        }
                    }))
                    .child(div().flex().items_center().justify_center().size(px(36.)).rounded(radius::NAV).bg(c.card).border_1().border_color(c.border).child(Icon::new(IconName::Download).size(IconSize::Nav).color(c.icon)))
                    .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child("Drop an export file here, or choose one"))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text_muted).child("Works with unencrypted exports from:"))
                    .child(div().flex().flex_wrap().justify_center().gap(space::S2).max_w(px(400.)).children(chips));
                let mut body = vec![drop.into_any_element()];
                body.extend(problem.clone().map(|why| Self::problem_drawn("vault-import-problem", why, cx)));
                body.push(muted("Read only on this computer. Closing this sheet forgets what was read.".into()));
                body
            }
            Step::Reading { file } => vec![div().debug_selector(|| "vault-import-reading".into()).flex().items_center().gap(space::S2).py(space::S6).text_ui(TypeSize::Small).text_color(c.text_muted).child(spinner("vault-import-spinner", IconSize::Nav, c.text_muted)).child(format!("Reading {file}…")).into_any_element()],
            Step::Encrypted { said } => {
                let mut body = vec![div().text_ui(TypeSize::Body).text_color(c.text).child("Kuvo can only read an unencrypted export file.").into_any_element()];
                body.push(match &said.help {
                    Some((title, line)) => Self::aside("vault-import-help", title.clone(), muted(line.clone()), cx),
                    None => muted(said.message.clone()),
                });
                body
            }
            Step::Pick(picking) => {
                let query = picking.search.read(cx).text().trim().to_lowercase();
                let mut items = picking.read.items.iter().filter(|item| query.is_empty() || item.name.to_lowercase().contains(&query) || item.site.as_deref().is_some_and(|site| site.contains(&query)) || item.username.as_deref().is_some_and(|user| user.to_lowercase().contains(&query))).cloned().collect::<Vec<_>>();
                items.sort_by_key(|item| item.name.to_lowercase());
                let count = items.len();
                let picked = picking.picked.clone();
                let rows = gpui::uniform_list("vault-import-list", count, cx.processor(move |_this, range: std::ops::Range<usize>, _, cx| {
                    let c = cx.theme().colors.clone();
                    range.map(|ix| {
                        let item = &items[ix];
                        let (id, quiet) = (item.id.clone(), item.already_in_vault);
                        let on = picked.contains(&item.id);
                        let line = item.site.iter().chain(item.username.iter()).cloned().collect::<Vec<_>>().join(" · ");
                        let selector = format!("vault-import-item-{}", item.id);
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector)
                            .w_full()
                            .h(px(44.))
                            .px(space::S3)
                            .flex()
                            .items_center()
                            .gap(space::S3)
                            .when(ix + 1 < count, |d| d.border_b_1().border_color(c.border))
                            .when(!quiet, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.tick(&id, cx))))
                            .child(Checkbox::new(SharedString::from(format!("vault-import-tick-{}", item.id)), on).disabled(quiet))
                            .child(div().flex().flex_none().items_center().justify_center().size(px(24.)).rounded(radius::NAV).border_1().border_color(c.border).bg(c.sunken).child(Icon::new(IconName::Globe).size(IconSize::Indicator).color(if quiet { c.text_faint } else { c.icon })))
                            .child(div().flex_1().min_w_0().flex().items_baseline().gap(space::S2).overflow_hidden()
                                .child(div().flex_none().text_ui(TypeSize::Body).medium().text_color(if quiet { c.text_faint } else { c.text }).child(item.name.clone()))
                                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(if quiet { c.text_faint } else { c.text_muted }).child(line)))
                            .when(quiet, |d| d.child(div().flex_none().text_ui(TypeSize::Small).text_color(c.text_faint).child("Already in your Vault")))
                            .into_any_element()
                    }).collect()
                })).w_full().h(px(((count.max(1)) as f32 * 44.).min(352.)));
                let who_words = match picking.who.as_str() {
                    "bots" => "My Bots".to_owned(),
                    "nobody" => "Nobody for Now".to_owned(),
                    bot => self.bots.bots.iter().find(|(id, _)| id == bot).map_or_else(|| "One bot".to_owned(), |(_, name)| format!("Only {name}")),
                };
                let (bots, this) = (self.bots.bots.clone(), cx.entity().downgrade());
                let trigger = Button::new("vault-import-who", who_words).icon_after(IconName::ChevronDown).size(ButtonSize::Small);
                let who = PopoverMenu::button("vault-import-who-menu", trigger, move |_, cx| {
                    let (bots, this) = (bots.clone(), this.clone());
                    cx.new(|cx| {
                        let pick = |this: gpui::WeakEntity<VaultSheet>, who: String| move |_: &mut Window, cx: &mut App| { this.update(cx, |this, cx| this.pick_who(&who, cx)).ok(); };
                        let mut menu = Menu::new(cx).width(px(240.)).entry(MenuEntry::new("My Bots").on_select(pick(this.clone(), "bots".into()))).entry(MenuEntry::new("Nobody for Now").on_select(pick(this.clone(), "nobody".into())));
                        if !bots.is_empty() {
                            menu = menu.separator();
                        }
                        for (id, name) in bots {
                            menu = menu.entry(MenuEntry::new(format!("Only {name}")).on_select(pick(this.clone(), id)));
                        }
                        menu
                    })
                });
                let ask_first = picking.ask_first;
                let mut body = vec![
                    div().debug_selector(|| "vault-import-search".into()).h(px(32.)).px(space::S3).flex().items_center().gap(space::S2).rounded(radius::NAV).border_1().border_color(c.border_strong).bg(c.card).child(Icon::new(IconName::Search).size(IconSize::Nav).color(c.text_faint)).child(div().flex_1().min_w_0().child(picking.search.clone())).into_any_element(),
                    div().rounded(radius::POPOVER).border_1().border_color(c.border).bg(c.card).overflow_hidden().child(rows).into_any_element(),
                    div().flex().items_center().gap(space::S2)
                        .child(div().text_ui(TypeSize::Body).text_color(c.text).child("Who can use them"))
                        .child(who)
                        .child(div().flex_1())
                        .child(Checkbox::new("vault-import-ask-first", ask_first).label("Ask first").on_change({
                            let this = cx.entity().downgrade();
                            move |on, _, cx| {
                                this.update(cx, |this, cx| {
                                    if let Step::Pick(picking) = &mut this.step { picking.ask_first = on; }
                                    cx.notify();
                                }).ok();
                            }
                        }))
                        .into_any_element(),
                ];
                body.extend(picking.problem.clone().map(|why| Self::problem_drawn("vault-import-problem", why, cx)));
                body
            }
            Step::Imported(imported) => {
                let failed = imported.added.failed.clone();
                let mut body = Vec::new();
                if !failed.is_empty() {
                    let open = imported.open;
                    body.push(div()
                        .id("vault-import-failed")
                        .debug_selector(|| "vault-import-failed".into())
                        .flex().items_center().gap(space::S1).cursor_pointer()
                        .text_ui(TypeSize::Body).text_color(c.warning_text)
                        .child(Icon::new(if open { IconName::ChevronDown } else { IconName::ChevronRight }).size(IconSize::Indicator).color(c.warning_text))
                        .child(format!("{} couldn’t be added", plural(failed.len() as u64, "item", "items")))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Step::Imported(imported) = &mut this.step { imported.open = !imported.open; }
                            cx.notify();
                        }))
                        .into_any_element());
                    if open {
                        body.push(div().pl(space::S5).flex().flex_col().gap(space::S1).children(failed.into_iter().map(|failed| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(failed.reason))).into_any_element());
                    }
                }
                let line = match &imported.trashed {
                    Some(Ok(())) => format!("{} is in the Trash.", imported.file),
                    Some(Err(_)) => format!("{} couldn’t be moved to the Trash. Delete it yourself: it isn’t encrypted.", imported.file),
                    None => format!("{} isn’t encrypted. Kuvo saved your items, so you don’t need to keep the file.", imported.file),
                };
                body.push(Self::aside("vault-import-export", "Delete your export file".into(), muted(line), cx));
                body
            }
            Step::Password(passwords) => {
                let mismatch = passwords.mismatch;
                let (password, confirm) = (passwords.password.clone(), passwords.confirm.clone());
                let problem = passwords.problem.clone();
                // (One eye shows both; the second field keeps its place under the first.)
                let eye = self.eye(cx);
                let spacer = div().flex_none().w(ButtonSize::Small.height()).into_any_element();
                let mut body = vec![
                    div().flex().flex_col().gap(space::S1_5).child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Password")).child(Self::with_eye(Self::password_frame("vault-backup-password".into(), password, false, cx), Some(eye))).into_any_element(),
                    div().flex().flex_col().gap(space::S1_5).child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Confirm password")).child(Self::with_eye(Self::password_frame("vault-backup-confirm".into(), confirm, mismatch, cx), Some(spacer)))
                        .when(mismatch, |d| d.child(div().debug_selector(|| "vault-backup-mismatch".into()).text_ui(TypeSize::Small).text_color(c.danger).child(MISMATCH)))
                        .child(muted("Without this password nobody can open the backup, not even Kuvo.".into())).into_any_element(),
                ];
                body.extend(problem.map(|why| Self::problem_drawn("vault-backup-problem", why, cx)));
                body
            }
            Step::Saved { saved } => {
                let (name, folder) = named(&saved.path);
                let mut body = vec![Self::file_card("vault-backup-file", IconName::Lock, name, format!("{folder} · {} · Encrypted", plural(saved.items, "item", "items")), None, cx)];
                if !saved.excluded.is_empty() {
                    body.push(muted(format!("{} kept only on another computer aren’t in it.", plural(saved.excluded.len() as u64, "item", "items"))));
                }
                body.push(muted("Keep this file and its password somewhere safe.".into()));
                body
            }
            Step::Restore(restoring) => {
                let wrong = restoring.wrong.clone();
                let (password, file, folder, size) = (restoring.password.clone(), restoring.file.clone(), restoring.folder.clone(), restoring.size);
                let eye = self.eye(cx);
                let change = Button::new("vault-restore-change", "Change…").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.choose_backup(cx))).into_any_element();
                let mut field = div().flex().flex_col().gap(space::S1_5).child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child("Backup password")).child(Self::with_eye(Self::password_frame("vault-restore-password".into(), password, wrong.is_some(), cx), Some(eye)));
                if let Some(wrong) = wrong {
                    field = field.child(div().debug_selector(|| "vault-restore-wrong".into()).text_ui(TypeSize::Small).text_color(c.danger).child(wrong));
                }
                vec![Self::file_card("vault-restore-file", IconName::Lock, file, format!("{folder} · {}", size_words(size)), Some(change), cx), field.into_any_element()]
            }
            Step::Preview(previewed) => {
                let opened = &previewed.opened;
                let made = opened.created_at.map(|at| format!("Backed up {}", crate::time::date(at, 0.))).unwrap_or_default();
                let mut said = format!("Adds {}.", plural(opened.to_add, "item", "items"));
                if opened.already_in_vault > 0 {
                    said.push_str(&format!(" {} in your Vault already and {} as {} {}.", if opened.already_in_vault == 1 { "1 is".to_owned() } else { format!("{} are", opened.already_in_vault) }, if opened.already_in_vault == 1 { "stays" } else { "stay" }, if opened.already_in_vault == 1 { "it" } else { "they" }, if opened.already_in_vault == 1 { "is" } else { "are" }));
                }
                let kinds = [(opened.by_kind.sign_ins, "sign-in", "sign-ins"), (opened.by_kind.api_keys, "API key", "API keys"), (opened.by_kind.ssh_keys, "SSH key", "SSH keys"), (opened.by_kind.files, "file", "files"), (opened.by_kind.notes, "note", "notes")]
                    .into_iter().filter(|(count, ..)| *count > 0).map(|(count, one, many)| plural(count, one, many)).collect::<Vec<_>>().join(" · ");
                let mut body = vec![
                    Self::file_card("vault-restore-file", IconName::Lock, previewed.file.clone(), made, None, cx),
                    Self::aside("vault-restore-what", said, muted(kinds), cx),
                ];
                if opened.will_rename > 0 {
                    body.push(muted(format!("{} the same name as one in your Vault and {} added with a number.", if opened.will_rename == 1 { "1 has".to_owned() } else { format!("{} have", opened.will_rename) }, if opened.will_rename == 1 { "is" } else { "are" })));
                }
                if opened.only_here_count > 0 {
                    body.push(muted(format!("Items saved as “Only on This Mac” will stay only on {}.", self.here).replace("This Mac", if cfg!(target_os = "macos") { "This Mac" } else { "This Computer" })));
                }
                body.extend(previewed.problem.clone().map(|why| Self::problem_drawn("vault-restore-problem", why, cx)));
                body
            }
            Step::Restored { added } => {
                let mut body = Vec::new();
                if !added.already_in_vault.is_empty() {
                    body.push(muted(format!("{} already in your Vault stayed as {} were.", plural(added.already_in_vault.len() as u64, "item", "items"), if added.already_in_vault.len() == 1 { "it" } else { "they" }).replace("as it were", "as it was")));
                }
                for failed in &added.failed {
                    body.push(muted(failed.reason.clone()));
                }
                body
            }
        }
    }

    fn foot(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let cancel = |cx: &mut Context<Self>| Button::new("vault-sheet-cancel", "Cancel").on_click(cx.listener(|this, _, _, cx| this.close(cx))).into_any_element();
        let done = |cx: &mut Context<Self>| Button::new("vault-sheet-done", "Done").primary().on_click(cx.listener(|this, _, _, cx| this.close(cx))).into_any_element();
        match &self.step {
            Step::Choose { .. } => vec![cancel(cx), Button::new("vault-import-choose", "Choose File…").primary().on_click(cx.listener(|this, _, _, cx| this.choose_export(cx))).into_any_element()],
            Step::Reading { .. } => vec![cancel(cx)],
            Step::Encrypted { .. } => vec![cancel(cx), Button::new("vault-import-choose", "Choose Another File…").primary().on_click(cx.listener(|this, _, _, cx| this.choose_export(cx))).into_any_element()],
            Step::Pick(picking) => {
                let count = picking.picked.len() as u64;
                let words = if count == 0 { "Add Items".to_owned() } else { format!("Add {}", plural(count, "Item", "Items")) };
                vec![cancel(cx), Button::new("vault-import-add", words).primary().disabled(count == 0).loading(picking.adding).on_click(cx.listener(|this, _, _, cx| this.add(cx))).into_any_element()]
            }
            Step::Imported(imported) => match &imported.trashed {
                None => vec![
                    Button::new("vault-sheet-done", "Done").on_click(cx.listener(|this, _, _, cx| this.close(cx))).into_any_element(),
                    Button::new("vault-import-trash", "Move It to the Trash").icon(IconName::Trash).primary().on_click(cx.listener(|this, _, _, cx| this.trash_export(cx))).into_any_element(),
                ],
                Some(Err(_)) => {
                    let path = imported.path.clone();
                    vec![
                        Button::new("vault-import-show", if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }).on_click(move |_, _, cx| cx.reveal_path(Path::new(&path))).into_any_element(),
                        done(cx),
                    ]
                }
                Some(Ok(())) => vec![done(cx)],
            },
            Step::Password(passwords) => vec![cancel(cx), Button::new("vault-backup-save", "Save Backup…").primary().loading(passwords.saving).disabled(!Self::can_save(passwords, cx)).on_click(cx.listener(|this, _, _, cx| this.save(cx))).into_any_element()],
            Step::Saved { saved } => {
                let path = saved.path.clone();
                vec![
                    Button::new("vault-backup-show", if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }).on_click(move |_, _, cx| cx.reveal_path(Path::new(&path))).into_any_element(),
                    done(cx),
                ]
            }
            Step::Restore(restoring) => vec![cancel(cx), Button::new("vault-restore-continue", "Continue").primary().loading(restoring.opening).on_click(cx.listener(|this, _, _, cx| this.open_backup(cx))).into_any_element()],
            Step::Preview(previewed) => vec![cancel(cx), Button::new("vault-restore-go", "Restore").primary().disabled(previewed.opened.to_add == 0).loading(previewed.restoring).on_click(cx.listener(|this, _, _, cx| this.restore(cx))).into_any_element()],
            Step::Restored { .. } => vec![done(cx)],
        }
    }

    /// The field focused as a step opens.
    fn first_field(&self) -> Option<Entity<TextField>> {
        match &self.step {
            Step::Pick(picking) => Some(picking.search.clone()),
            Step::Password(passwords) => Some(passwords.password.clone()),
            Step::Restore(restoring) => Some(restoring.password.clone()),
            _ => None,
        }
    }
}

impl Render for VaultSheet {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        if std::mem::take(&mut self.wants_focus) {
            match self.first_field() {
                Some(field) => window.focus(&field.focus_handle(cx), cx),
                None => window.focus(&self.focus, cx),
            }
        }
        let wide = matches!(self.step, Step::Pick(_));
        let (title, mark, line) = (self.title(), self.mark(cx), self.line());
        let body = self.body(cx);
        let foot = self.foot(cx);
        let busy = matches!(self.step, Step::Reading { .. });
        let _ = Value::Null;
        div()
            .id("vault-sheet")
            .debug_selector(|| "vault-sheet".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
                super::form::tab_moves_focus(event, window, cx);
            }))
            .w(px(if wide { 640. } else { 540. }))
            .max_w_full()
            .max_h(px(720.))
            .flex()
            .flex_col()
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .occlude()
            .child(
                div()
                    .px(space::S6)
                    .pt(space::S6)
                    .pb(space::S3)
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .children(mark)
                            .child(div().debug_selector(|| "vault-sheet-title".into()).flex_1().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(title))
                            .child(Button::icon_only("vault-sheet-x", IconName::Close, "Close").ghost().size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close(cx)))),
                    )
                    .children(line.map(|line| div().debug_selector(|| "vault-sheet-line".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(line))),
            )
            .child(div().id("vault-sheet-body").flex_1().min_h_0().overflow_y_scroll().px(space::S6).py(space::S2).flex().flex_col().gap(space::S4).children(body))
            .child(
                div()
                    .px(space::S6)
                    .pt(space::S3)
                    .pb(space::S6)
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).children(match &self.step {
                        Step::Pick(picking) => Some(format!("{} of {} selected", picking.picked.len(), picking.read.items.len())),
                        _ => None,
                    }))
                    .when(busy, |d| d.child(spinner("vault-sheet-busy", IconSize::Nav, c.text_muted)))
                    .children(foot),
            )
    }
}
