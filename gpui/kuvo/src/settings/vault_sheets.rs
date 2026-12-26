//! The Vault's own sheets, on the computer whose Vault it is (docs/architecture/vault-08.md,
//! `vault.import` and `vault.export`): importing items from a password manager's export, and
//! exporting the vault's items to a file in Bitwarden's format. Each step replaces the one before
//! in the same sheet; closing it at any step forgets what was read. The files are read and written
//! by the box on this computer; what's refused is said in the box's words.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, Focusable as _, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, PathPromptOptions,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder as _, px,
};
use kuvo_box::BoxClient;
use kuvo_box::vault::{Added, Answered, Exported, Found, FoundKind, Read, Said};
use kuvo_ui::{
    ActiveTheme, Icon, IconName, IconSize, Notice, StyledType, TextField, TextFieldEvent, TypeSize,
    button::{Button, ButtonSize},
    menu::{Menu, MenuEntry, PopoverMenu},
    small::{Checkbox, LoadingLabel, spinner},
    theme::{radius, space},
};
use serde_json::{Value, json};

/// Which of the Vault's sheets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Which {
    Import,
    Export,
}

impl Which {
    pub fn of(name: &str) -> Option<Which> {
        match name {
            "vault-import" => Some(Which::Import),
            "vault-export" => Some(Which::Export),
            _ => None,
        }
    }
}

/// Who may use what's imported, as the add sheets offer it: My Bots, nobody for now, or one bot.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Bots {
    /// Each bot, by id and name, with its computer where the add sheets say it.
    pub bots: Vec<(String, String, Option<String>)>,
    /// Why some may be missing (a computer that hasn't said its bots yet).
    pub missing: Option<String>,
}

pub enum VaultSheetEvent {
    /// Closed: what it read or opened is forgotten.
    Closed,
    /// The vault changed (items added): the page is read again.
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
    Export { saving: bool, problem: Option<String> },
    Exported { exported: Exported, open: bool },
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
    /// Everything in the file is in the Vault now: nothing failed, left out or not picked, so
    /// moving it to the Trash is offered.
    whole: bool,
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
}

impl EventEmitter<VaultSheetEvent> for VaultSheet {}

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
        let step = match which {
            Which::Import => Step::Choose { problem: None },
            Which::Export => Step::Export { saving: false, problem: None },
        };
        VaultSheet { client, live, step, bots, here, focus: cx.focus_handle(), wants_focus: true, work: None, subscriptions: Vec::new() }
    }

    fn field(&mut self, placeholder: &str, cx: &mut Context<Self>) -> Entity<TextField> {
        let entity = cx.new(|cx| TextField::new(cx).in_frame().placeholder(placeholder.to_owned()));
        self.subscriptions.push(cx.subscribe(&entity, |this: &mut VaultSheet, _, event: &TextFieldEvent, cx| match event {
            TextFieldEvent::Changed => this.typed(cx),
            TextFieldEvent::Submit(_) => this.go(cx),
            TextFieldEvent::Cancel => this.close(cx),
        }));
        entity
    }

    /// What its steps run: in the background, or at once in tests and shots.
    fn spawn<T: Send + 'static>(&mut self, work: impl FnOnce() -> T + Send + 'static, then: impl FnOnce(&mut Self, T, &mut Context<Self>) + 'static, cx: &mut Context<Self>) {
        let live = self.live;
        let started = crate::live::run(
            self,
            live,
            cx,
            work,
            move |this, done, cx| {
                then(this, done, cx);
                cx.notify();
            },
        );
        started.keep(&mut self.work);
        cx.notify();
    }

    /// Something typed (the search): the list follows it.
    fn typed(&mut self, cx: &mut Context<Self>) {
        cx.notify();
    }

    /// Closed (Cancel, Escape, the X): what was read is forgotten at once.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Step::Pick(picking) = &self.step {
            let (client, token) = (self.client.clone(), picking.read.token.clone());
            self.forget(move || client.forget_export(&token).ok());
        }
        cx.emit(VaultSheetEvent::Closed);
    }

    /// A click outside it: it goes only at a step with nothing typed or picked in it.
    pub fn dismissed(&mut self, cx: &mut Context<Self>) {
        let keeps = match &self.step {
            Step::Pick(picking) => !picking.picked.is_empty() || !picking.search.read(cx).text().is_empty(),
            Step::Reading { .. } | Step::Export { saving: true, .. } => true,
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
            Step::Export { .. } => self.export(cx),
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
                    let search = this.field(&format!("Search {}…", plural(read.items.len() as u64, "item", "items")), cx);
                    this.wants_focus = true;
                    Step::Pick(Box::new(Picking { read, file, path, picked: BTreeSet::new(), search, who: "bots".into(), ask_first: false, adding: false, problem: None }))
                }
                Ok(Err(said)) if said.code.as_deref() == Some("encrypted_export") => Step::Encrypted { said },
                Ok(Err(said)) => Step::Choose { problem: Some(said.message) },
                Err(error) => Step::Choose { problem: Some(kuvo_box::accounts::said(&error)) },
            };
        }, cx);
    }

    /// An item ticked or not (one already in the Vault can't be).
    pub fn tick(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Step::Pick(picking) = &mut self.step
            && picking.read.items.iter().any(|item| item.id == id && !item.already_in_vault)
            && !picking.picked.remove(id)
        {
            picking.picked.insert(id.to_owned());
        }
        cx.notify();
    }

    /// The bots as the page has them now (one heard of or gone since it opened).
    pub fn bots_are(&mut self, bots: Bots, cx: &mut Context<Self>) {
        if self.bots != bots && !bots.bots.is_empty() {
            self.bots = bots;
            cx.notify();
        }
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
                    // (Only a file whose every item is in the Vault now is offered to the Trash.)
                    let read = &picking.read;
                    let fields = &read.left_out_fields;
                    let here = read.items.iter().filter(|item| item.already_in_vault || picking.picked.contains(&item.id)).count();
                    let whole = added.failed.is_empty() && read.skipped.total == 0 && fields.totp + fields.notes + fields.custom_fields + fields.other == 0 && here == read.items.len();
                    let (file, path) = (picking.file.clone(), picking.path.clone());
                    this.step = Step::Imported(Box::new(Imported { added, file, path, open: true, trashed: None, whole }));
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

    // MARK: Export

    /// Export…: where to save it asked, then the file written there.
    fn export(&mut self, cx: &mut Context<Self>) {
        if matches!(self.step, Step::Export { saving: true, .. }) {
            return;
        }
        let now = crate::time::now_ms();
        let today = crate::time::day(now, crate::pasted::utc_offset((now / 1000.) as i64), 0);
        let picked = cx.prompt_for_new_path(&dirs_documents(), Some(&format!("kuvo-vault-{today}.json")));
        self.work = Some(cx.spawn(async move |this, cx| {
            // (Cancelled there: the sheet stays as it was.)
            let Ok(Ok(Some(path))) = picked.await else { return };
            this.update(cx, |this, cx| this.export_to(path, cx)).ok();
        }));
    }

    /// The vault's items written by the box to a new file at `path` (the save window's, or a test's).
    pub fn export_to(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Step::Export { saving, problem } = &mut self.step else { return };
        (*saving, *problem) = (true, None);
        let client = self.client.clone();
        let path = path.to_string_lossy().into_owned();
        self.spawn(move || client.export_vault(&path), |this, done: Answered<Exported>, cx| {
            let _ = cx;
            let Step::Export { saving, problem } = &mut this.step else { return };
            *saving = false;
            match done {
                Ok(Ok(exported)) => this.step = Step::Exported { exported, open: false },
                Ok(Err(said)) => *problem = Some(said.message),
                Err(error) => *problem = Some(kuvo_box::accounts::said(&error)),
            }
        }, cx);
    }

    /// What's typed in a step's field (tests and shots).
    pub fn type_in(&mut self, field: &str, text: &str, cx: &mut Context<Self>) {
        let entity = match (&self.step, field) {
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
            Step::Export { .. } => "export",
            Step::Exported { .. } => "exported",
        }
    }

    /// What the list says of the item `id` (its line, and what's beside it), where it's read (tests).
    pub fn listed(&self, id: &str) -> Option<(String, Option<&'static str>)> {
        let Step::Pick(picking) = &self.step else { return None };
        picking.read.items.iter().find(|item| item.id == id).map(listed_words)
    }

    /// What it says is wrong now, where it says something (tests).
    pub fn problem(&self) -> Option<String> {
        match &self.step {
            Step::Choose { problem } => problem.clone(),
            Step::Encrypted { said } => Some(said.message.clone()),
            Step::Pick(picking) => picking.problem.clone(),
            Step::Export { problem, .. } => problem.clone(),
            _ => None,
        }
    }
}

/// An item's icon in the list, by what it becomes here.
fn found_icon(item: &Found) -> IconName {
    match (item.kind, item.source_kind.as_deref()) {
        (_, Some("ssh-key")) => IconName::Terminal,
        (FoundKind::Key, _) => IconName::Key,
        (FoundKind::Note, _) => IconName::Note,
        (FoundKind::File, _) => IconName::File,
        (FoundKind::Login, _) => IconName::Globe,
    }
}

/// An item's line in the list (what it is, its rules, its site and username), and what's said
/// beside it.
fn listed_words(item: &Found) -> (String, Option<&'static str>) {
    let line = item.kind_words().into_iter().chain(item.rule_words().map(str::to_owned)).chain(item.site.iter().cloned()).chain(item.username.iter().cloned()).collect::<Vec<_>>().join(" · ");
    (line, if item.already_in_vault { Some("Already in your Vault") } else { conflict_words(item) })
}

/// What's said beside an item that's added beside one like it.
fn conflict_words(item: &Found) -> Option<&'static str> {
    if item.credential_conflict == Some(true) {
        Some("Same sign-in as another")
    } else if item.name_conflict == Some(true) {
        Some("Added with a number")
    } else {
        None
    }
}

/// What of the items read isn't brought in (one-time codes, notes, fields), in one line.
fn left_out_words(read: &Read) -> Option<String> {
    let fields = &read.left_out_fields;
    let parts = [(fields.totp, "one-time code", "one-time codes"), (fields.notes, "note", "notes"), (fields.custom_fields, "custom field", "custom fields"), (fields.other, "other detail", "other details")]
        .into_iter()
        .filter(|(count, ..)| *count > 0)
        .map(|(count, one, many)| plural(count, one, many))
        .collect::<Vec<_>>();
    (!parts.is_empty()).then(|| format!("Not brought in: {}.", parts.join(" · ")))
}

/// Where an export is suggested: Documents, else home.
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
            Step::Pick(_) => "Choose Items to Add".into(),
            Step::Imported(imported) => match imported.added.added.len() as u64 {
                0 => "No items added".into(),
                count => format!("{} added", plural(count, "item", "items")),
            },
            Step::Export { .. } => "Export the Vault".into(),
            Step::Exported { .. } => "Vault exported".into(),
        }
    }

    /// The title's mark: a check once it's done, a warning where it can't go on.
    fn mark(&self, cx: &App) -> Option<AnyElement> {
        let c = &cx.theme().colors;
        match &self.step {
            Step::Imported(imported) if !imported.added.added.is_empty() => Some(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
            Step::Exported { .. } => Some(Icon::new(IconName::Check).size(IconSize::Nav).color(c.success).into_any_element()),
            Step::Encrypted { .. } => Some(Icon::new(IconName::Warning).size(IconSize::Nav).color(c.warning).into_any_element()),
            _ => None,
        }
    }

    fn line(&self) -> Option<String> {
        match &self.step {
            Step::Choose { .. } | Step::Reading { .. } => Some("You’ll choose which items to add on the next step.".into()),
            Step::Pick(picking) => {
                let mut line = format!("{} in {}", plural(picking.read.items.len() as u64, "item", "items"), picking.file);
                let left = picking.read.skipped.total.max(picking.read.skipped.cards + picking.read.skipped.identities);
                if left > 0 {
                    line.push_str(&format!(" · {} Kuvo can’t keep left out", left));
                }
                Some(line)
            }
            Step::Export { .. } => Some(format!("Your sign-ins, API keys, SSH keys and notes on {}, in Bitwarden’s format. Other password managers and Kuvo’s Import can read it.", self.here)),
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

    fn body(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let c = cx.theme().colors.clone();
        let muted = |words: String| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(words).into_any_element();
        match &self.step {
            Step::Choose { problem } => {
                let chips = WORKS_WITH.iter().map(|app| kuvo_ui::Chip::new(SharedString::from(format!("vault-works-with-{app}")), *app).pill().quiet());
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
            Step::Reading { file } => vec![div().py(space::S6).child(LoadingLabel::new("vault-import-reading", format!("Reading {file}…")).compact()).into_any_element()],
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
                        let (line, aside) = listed_words(item);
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
                            .when(ix + 1 < count, |d| d.relative().child(kuvo_ui::Divider::row_edge(space::S3).bottom_0()))
                            .when(!quiet, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.tick(&id, cx))))
                            .child(Checkbox::new(SharedString::from(format!("vault-import-tick-{}", item.id)), on).disabled(quiet))
                            .child(div().flex().flex_none().items_center().justify_center().size(px(24.)).rounded(radius::NAV).border_1().border_color(c.border).bg(c.sunken).child(Icon::new(found_icon(item)).size(IconSize::Indicator).color(if quiet { c.text_faint } else { c.icon })))
                            .child(div().flex_1().min_w_0().flex().items_baseline().gap(space::S2).overflow_hidden()
                                .child(div().flex_none().text_ui(TypeSize::Body).medium().text_color(if quiet { c.text_faint } else { c.text }).child(item.name.clone()))
                                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(if quiet { c.text_faint } else { c.text_muted }).child(line)))
                            .when_some(aside, |d, aside| d.child(div().flex_none().text_ui(TypeSize::Small).text_color(c.text_faint).child(aside)))
                            .into_any_element()
                    }).collect()
                })).w_full().h(px(((count.max(1)) as f32 * 44.).min(352.)));
                let who_words = match picking.who.as_str() {
                    "bots" => "My Bots".to_owned(),
                    "nobody" => "Nobody for Now".to_owned(),
                    bot => self.bots.bots.iter().find(|(id, _, _)| id == bot).map_or_else(|| "One bot".to_owned(), |(_, name, place)| match place {
                        Some(place) => format!("Only {name} ({place})"),
                        None => format!("Only {name}"),
                    }),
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
                        for (id, name, place) in bots {
                            let mut entry = MenuEntry::new(format!("Only {name}"));
                            if let Some(place) = place {
                                entry = entry.detail(place);
                            }
                            menu = menu.entry(entry.on_select(pick(this.clone(), id)));
                        }
                        menu
                    })
                });
                let ask_first = picking.ask_first;
                let left_out = left_out_words(&picking.read);
                let mut body = vec![
                    kuvo_ui::SearchField::new("vault-import-search", &picking.search).into_any_element(),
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
                body.extend(self.bots.missing.clone().map(|words| div().debug_selector(|| "vault-import-bots-missing".into()).child(muted(words)).into_any_element()));
                body.extend(left_out.map(|words| div().debug_selector(|| "vault-import-left-out".into()).child(muted(words)).into_any_element()));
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
                        .child(format!("{} couldn’t be added", plural(failed.len() as u64, "item", "items")))
                        .child(kuvo_ui::Disclosure::new(open).vertical().color(c.warning_text))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Step::Imported(imported) = &mut this.step { imported.open = !imported.open; }
                            cx.notify();
                        }))
                        .into_any_element());
                    if open {
                        body.push(div().pl(space::S5).flex().flex_col().gap(space::S1).children(failed.into_iter().map(|failed| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(failed.reason))).into_any_element());
                    }
                }
                if imported.whole {
                    let line = match &imported.trashed {
                        Some(Ok(())) => format!("{} is in the Trash.", imported.file),
                        Some(Err(_)) => format!("{} couldn’t be moved to the Trash. Delete it yourself: it isn’t encrypted.", imported.file),
                        None => format!("{} isn’t encrypted. Kuvo saved your items, so you don’t need to keep the file.", imported.file),
                    };
                    body.push(Self::aside("vault-import-export", "Delete your export file".into(), muted(line), cx));
                } else {
                    let line = format!("Some of {} isn’t in your Vault. It isn’t encrypted, so delete it once you’re done with it.", imported.file);
                    body.push(Self::aside("vault-import-export", "Keep your export file for now".into(), muted(line), cx));
                }
                body
            }
            Step::Export { problem, .. } => {
                let mut body = vec![
                    Notice::inline("vault-export-readable", kuvo_ui::Tone::Warning, "Anyone with this file can read your passwords and keys").detail("It isn’t encrypted. Keep it somewhere safe, and delete it once you’re done with it.").callout().into_any_element(),
                    div().debug_selector(|| "vault-export-files".into()).child(muted("Files in the Vault aren’t included.".into())).into_any_element(),
                ];
                body.extend(problem.clone().map(|why| Self::problem_drawn("vault-export-problem", why, cx)));
                body
            }
            Step::Exported { exported, open } => {
                let (name, folder) = named(&exported.path);
                let mut body = vec![Self::file_card("vault-export-file", IconName::File, name, format!("{folder} · {} · Not encrypted", plural(exported.items, "item", "items")), None, cx)];
                if !exported.excluded.is_empty() {
                    let open = *open;
                    body.push(div()
                        .id("vault-export-excluded")
                        .debug_selector(|| "vault-export-excluded".into())
                        .flex().items_center().gap(space::S1).cursor_pointer()
                        .text_ui(TypeSize::Body).text_color(c.text)
                        .child(format!("{} left out", plural(exported.excluded.len() as u64, "item", "items")))
                        .child(kuvo_ui::Disclosure::new(open).vertical())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Step::Exported { open, .. } = &mut this.step { *open = !*open; }
                            cx.notify();
                        }))
                        .into_any_element());
                    if open {
                        let lines = exported.excluded.iter().map(|left| div().text_ui(TypeSize::Small).text_color(c.text_muted).child(format!("{} · {}", left.name, left.reason)));
                        body.push(div().debug_selector(|| "vault-export-excluded-list".into()).pl(space::S5).flex().flex_col().gap(space::S1).children(lines).into_any_element());
                    }
                }
                body.push(muted("It isn’t encrypted: delete it once you’re done with it.".into()));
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
                None if !imported.whole => {
                    let path = imported.path.clone();
                    vec![
                        Button::new("vault-import-show", if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }).on_click(move |_, _, cx| cx.reveal_path(Path::new(&path))).into_any_element(),
                        done(cx),
                    ]
                }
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
            Step::Export { saving, .. } => vec![cancel(cx), Button::new("vault-export-save", "Export…").primary().loading(*saving).on_click(cx.listener(|this, _, _, cx| this.export(cx))).into_any_element()],
            Step::Exported { exported, .. } => {
                let path = exported.path.clone();
                vec![
                    Button::new("vault-export-show", if cfg!(target_os = "macos") { "Show in Finder" } else { "Show in Folder" }).on_click(move |_, _, cx| cx.reveal_path(Path::new(&path))).into_any_element(),
                    done(cx),
                ]
            }
        }
    }

    /// The field focused as a step opens.
    fn first_field(&self) -> Option<Entity<TextField>> {
        match &self.step {
            Step::Pick(picking) => Some(picking.search.clone()),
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
        let count = match &self.step {
            Step::Pick(picking) => Some(format!("{} of {} selected", picking.picked.len(), picking.read.items.len())),
            _ => None,
        };
        let mut sheet = kuvo_ui::Modal::new("vault-sheet", title.clone())
            .bars()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close(cx);
                }
                kuvo_ui::tab_order::moves_focus(event, window, cx);
            }))
            .w(px(if wide { 640. } else { 540. }))
            .max_h(px(720.))
            .occlude()
            .title_element(
                div()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .children(mark)
                    .child(div().debug_selector(|| "vault-sheet-title".into()).flex_1().min_w_0().truncate().text_ui(TypeSize::Body).medium().text_color(c.text).child(title)),
            )
            .when_some(line, |d, line| d.description_element(div().debug_selector(|| "vault-sheet-line".into()).child(line)))
            .children(body)
            .footer_start(
                div()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(space::S2)
                    .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text_muted).children(count))
                    .when(busy, |d| d.child(spinner("vault-sheet-busy", IconSize::Nav, c.text_muted))),
            );
        for button in foot {
            sheet = sheet.button(button);
        }
        sheet
    }
}
