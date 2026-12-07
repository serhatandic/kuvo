//! New Skill and Edit, on a page of their own (#5476): the skill's name over "Use it when", its
//! instructions in a large Markdown editor with Write and Preview, its other files beside it, and an
//! agent to draft it there. The box (`kuvo/marketplace/skill-editor`, a box with
//! `marketplace.skills.editor`) holds what's written until it's saved, says every word on the page,
//! checks the name on every computer (`skill-name`), and runs the agent; this page draws what it
//! says and sends what's typed, one change at a time, each made to the version it last said.
//!
//! The Marketplace's list stays beside it: the page takes the Marketplace's place in the window.

use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, KeyDownEvent, PathPromptOptions, Render, SharedString, Subscription,
    Task, Window, div, prelude::*, px,
};
use kuvo_box::BoxClient;
use kuvo_box::marketplace::{EditorAct, EditorFields, NameCheck, SkillEditor};
use kuvo_box::models::Offered;
use kuvo_box::typed::ModelRef;
use kuvo_ui::markdown::Markdown;
use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu, PopoverMenuHandle};
use kuvo_ui::text_field::{TextField, TextFieldEvent};
use kuvo_ui::theme::{radius, space};
use kuvo_ui::{ActiveTheme, Button, ButtonSize, Icon, IconName, IconSize, StyledType, TypeSize};

use crate::areas::Reading;

/// What the page tells the Marketplace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// Back to the list (what's written stays held by the box).
    Closed,
    /// Saved for every computer: back to the list, read again.
    Saved,
}

impl EventEmitter<EditorEvent> for SkillEditorView {}

const SKILL_MD: &str = "SKILL.md";
/// How long typing pauses before what's typed is sent.
const KEEP_AFTER: Duration = Duration::from_millis(500);
/// How long the name rests before it's checked.
const CHECK_AFTER: Duration = Duration::from_millis(350);
/// Between reads while an agent drafts (the box waits for a change before it answers).
const FOLLOW_GAP: Duration = Duration::from_millis(300);

/// A change waiting its turn to be sent.
enum Queued {
    /// The three fields as they are when it's sent.
    Fields,
    /// One change, then what the page does with the answer.
    Act(EditorAct, After),
}

#[derive(Clone, Debug, PartialEq)]
enum After {
    /// The fields stay as typed.
    Keep,
    /// The fields show what the box holds now.
    Refill,
    /// `path` is the file shown.
    Pick(String),
    /// Back to the list.
    Close,
    Saved,
}

/// The sheet for a file's name: a new text file's, or a file's new one.
struct NameSheet {
    renaming: Option<String>,
    field: Entity<TextField>,
}

pub struct SkillEditorView {
    client: BoxClient,
    /// The skill being changed (none: a new one).
    skill: Option<String>,
    editor: Reading<SkillEditor>,
    name: Entity<TextField>,
    description: Entity<TextField>,
    instructions: Entity<TextField>,
    /// The file shown, when it isn't SKILL.md.
    file_text: Entity<TextField>,
    /// What the agent is asked to draft.
    request: Entity<TextField>,
    /// A change the agent is asked for, once it's drafted.
    change: Entity<TextField>,
    picked: String,
    preview: bool,
    /// Writing it yourself: the agent's invitation set aside.
    writing: bool,
    /// Draft with an Agent pressed over what's written: its bar shown.
    asking: bool,
    offered: Option<Offered>,
    model: Option<ModelRef>,
    model_menu: PopoverMenuHandle,
    check: Option<NameCheck>,
    checking: Option<Task<()>>,
    queue: VecDeque<Queued>,
    sending: bool,
    keeping: Option<Task<()>>,
    keeping_file: Option<Task<()>>,
    /// Following an agent as it drafts.
    following: bool,
    problem: Option<String>,
    name_sheet: Option<NameSheet>,
    deleting: Option<String>,
    sheet_focus: FocusHandle,
    _typed: Vec<Subscription>,
}

impl SkillEditorView {
    /// `skill`: yours to change (none: a new one). `picked`, `preview`: what's shown first.
    pub fn new(client: BoxClient, skill: Option<String>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name = cx.new(|cx| TextField::new(cx).bare().title());
        let description = cx.new(|cx| TextField::new(cx).multi_line(2, 6).submits_on_enter(false));
        let instructions = cx.new(|cx| TextField::new(cx).bare().multi_line(16, 4000).submits_on_enter(false));
        let file_text = cx.new(|cx| TextField::new(cx).bare().mono().multi_line(16, 4000).submits_on_enter(false));
        let request = cx.new(|cx| TextField::new(cx).multi_line(3, 6).submits_on_enter(false));
        let change = cx.new(|cx| TextField::new(cx).bare().submits_on_enter(true));
        let mut typed = Vec::new();
        for field in [&name, &description, &instructions] {
            let is_name = field == &name;
            typed.push(cx.subscribe_in(field, window, move |this, _, event: &TextFieldEvent, _, cx| {
                if *event == TextFieldEvent::Changed {
                    this.typed(is_name, cx);
                }
            }));
        }
        typed.push(cx.subscribe_in(&file_text, window, |this, _, event: &TextFieldEvent, _, cx| {
            if *event == TextFieldEvent::Changed {
                this.file_typed(cx);
            }
        }));
        typed.push(cx.subscribe_in(&request, window, |_, _, event: &TextFieldEvent, _, cx| {
            if *event == TextFieldEvent::Changed {
                cx.notify();
            }
        }));
        typed.push(cx.subscribe_in(&change, window, |this, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Submit(words) if !words.trim().is_empty() => {
                let words = words.trim().to_owned();
                this.ask_agent(words, window, cx);
            }
            TextFieldEvent::Cancel => {
                this.asking = false;
                cx.notify();
            }
            _ => cx.notify(),
        }));
        let mut view = SkillEditorView {
            client,
            skill,
            editor: Reading::NotYet,
            name,
            description,
            instructions,
            file_text,
            request,
            change,
            picked: SKILL_MD.into(),
            preview: false,
            writing: false,
            asking: false,
            offered: None,
            model: None,
            model_menu: PopoverMenuHandle::default(),
            check: None,
            checking: None,
            queue: VecDeque::new(),
            sending: false,
            keeping: None,
            keeping_file: None,
            following: false,
            problem: None,
            name_sheet: None,
            deleting: None,
            sheet_focus: cx.focus_handle(),
            _typed: typed,
        };
        view.read(cx);
        view.read_models(cx);
        view
    }

    /// Shows `path` and Preview (or Write) as it's first drawn (shots).
    pub fn show(&mut self, path: &str, preview: bool, cx: &mut Context<Self>) {
        self.preview = preview;
        self.pick(path.to_owned(), cx);
    }

    /// The window's title: its name, or the page's.
    pub fn title(&self, cx: &App) -> Option<(String, String)> {
        let Reading::Ready(editor) = &self.editor else { return None };
        let name = self.name.read(cx).text().trim().to_owned();
        Some((if name.is_empty() { editor.word("new") } else { name }, editor.word("back")))
    }

    pub fn skill(&self) -> Option<&str> {
        self.skill.as_deref()
    }

    /// What's in its three fields now.
    pub fn written(&self, cx: &App) -> EditorFields {
        self.fields(cx)
    }

    /// The file shown, and its text in the editor (SKILL.md's: the instructions).
    pub fn shown_file(&self, cx: &App) -> (String, String) {
        let text = if self.picked == SKILL_MD { self.instructions.read(cx).text() } else { self.file_text.read(cx).text() };
        (self.picked.clone(), text.to_owned())
    }

    fn read(&mut self, cx: &mut Context<Self>) {
        self.read_again(true, cx);
    }

    /// What the box holds, read again (`refill`: shown in the fields; else they stay as typed).
    fn read_again(&mut self, refill: bool, cx: &mut Context<Self>) {
        let (client, skill) = (self.client.clone(), self.skill.clone());
        let read = cx.background_executor().spawn(async move { client.skill_editor(skill.as_deref(), None) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| match read {
                Ok(editor) => {
                    this.take(editor, refill, cx);
                    // (What's typed and refused meanwhile goes again, to the version read.)
                    if !refill && this.differs(cx) {
                        this.keep_now(cx);
                    }
                }
                Err(error) => {
                    if !matches!(this.editor, Reading::Ready(_)) {
                        this.editor = Reading::Failed(kuvo_box::accounts::said(&error));
                    } else {
                        this.problem = Some(kuvo_box::accounts::said(&error));
                    }
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The models this computer drafts with, and the one it starts on.
    fn read_models(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        let read = cx.background_executor().spawn(async move { client.offered_models(None, None) });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            this.update(cx, |this, cx| {
                let offered = read.unwrap_or_default();
                this.offered = Some(offered);
                this.settle_model();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// The model it last drafted with, or the one the box starts on, or the first offered.
    fn settle_model(&mut self) {
        let Some(offered) = &self.offered else { return };
        let fits = |model: &ModelRef| offered.models.iter().any(|each| each.is_offered() && each.is(model));
        if self.model.as_ref().is_some_and(fits) {
            return;
        }
        let drafted = match &self.editor {
            Reading::Ready(editor) => editor.model.clone().filter(fits),
            _ => None,
        };
        self.model = drafted.or_else(|| offered.starting.clone().flatten().filter(fits)).or_else(|| offered.models.iter().find(|model| model.is_offered()).map(|model| model.reference()));
    }

    fn fields(&self, cx: &App) -> EditorFields {
        EditorFields {
            name: self.name.read(cx).text().to_owned(),
            description: self.description.read(cx).text().to_owned(),
            instructions: self.instructions.read(cx).text().to_owned(),
        }
    }

    /// What the box said: kept, and (`refill`) shown in the fields.
    fn take(&mut self, editor: SkillEditor, refill: bool, cx: &mut Context<Self>) {
        let first = !matches!(self.editor, Reading::Ready(_));
        if first {
            let words = |key: &str| editor.word(key);
            self.name.update(cx, |field, _| field.set_placeholder(words("namePlaceholder")));
            self.description.update(cx, |field, _| field.set_placeholder(words("descriptionPlaceholder")));
            self.request.update(cx, |field, _| field.set_placeholder(words("draftPlaceholder")));
            self.change.update(cx, |field, _| field.set_placeholder(words("changePlaceholder")));
        }
        if refill {
            let (name, description, instructions) = (editor.name.clone(), editor.description.clone(), editor.instructions.clone());
            self.name.update(cx, |field, cx| if field.text() != name { field.set_text(name, cx) });
            self.description.update(cx, |field, cx| if field.text() != description { field.set_text(description, cx) });
            self.instructions.update(cx, |field, cx| if field.text() != instructions { field.set_text(instructions, cx) });
        }
        let drafting = editor.drafting();
        let renamed = first || refill;
        self.editor = Reading::Ready(editor);
        if !self.files().iter().any(|file| file.path == self.picked) {
            self.picked = SKILL_MD.into();
        }
        if refill {
            self.fill_file(cx);
        }
        self.lock_fields(drafting, cx);
        if drafting {
            self.asking = false;
            self.follow(cx);
        }
        self.settle_model();
        if renamed {
            self.check_name_soon(cx);
        }
        cx.notify();
    }

    fn lock_fields(&self, locked: bool, cx: &mut Context<Self>) {
        for field in [&self.name, &self.description, &self.instructions, &self.file_text] {
            field.update(cx, |field, cx| field.set_disabled(locked, cx));
        }
    }

    fn files(&self) -> &[kuvo_box::marketplace::EditorFile] {
        match &self.editor {
            Reading::Ready(editor) => &editor.files,
            _ => &[],
        }
    }

    /// The picked file's text in its field.
    fn fill_file(&mut self, cx: &mut Context<Self>) {
        if self.picked == SKILL_MD {
            return;
        }
        let text = self.files().iter().find(|file| file.path == self.picked).and_then(|file| file.text.clone()).unwrap_or_default();
        self.file_text.update(cx, |field, cx| if field.text() != text { field.set_text(text, cx) });
    }

    fn pick(&mut self, path: String, cx: &mut Context<Self>) {
        if path == self.picked {
            return;
        }
        self.keep_file_now(cx);
        self.picked = path;
        self.fill_file(cx);
        cx.notify();
    }

    // ---- Sending what's typed ----

    /// A field changed: typed in, or set to what the box holds (a field's change is told after
    /// it's set, so the box's own words are told apart by being the box's).
    fn typed(&mut self, is_name: bool, cx: &mut Context<Self>) {
        if is_name {
            self.check = None;
            self.check_name_soon(cx);
        }
        if !self.differs(cx) {
            cx.notify();
            return;
        }
        self.problem = None;
        self.keeping = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            this.update(cx, |this, cx| this.keep_now(cx)).ok();
        }));
        cx.notify();
    }

    /// Whether the fields say other than the box holds (a field keeps no `\r`), and it isn't
    /// being drafted.
    fn differs(&self, cx: &App) -> bool {
        let fields = self.fields(cx);
        match &self.editor {
            Reading::Ready(editor) => !editor.drafting() && (fields.name != editor.name || fields.description != plain(&editor.description) || fields.instructions != plain(&editor.instructions)),
            _ => false,
        }
    }

    /// What's typed in the three fields, sent now (once: a later send takes the newest).
    fn keep_now(&mut self, cx: &mut Context<Self>) {
        self.keeping = None;
        if !self.queue.iter().any(|queued| matches!(queued, Queued::Fields)) {
            self.queue.push_back(Queued::Fields);
        }
        self.send_next(cx);
    }

    fn file_typed(&mut self, cx: &mut Context<Self>) {
        let text = self.file_text.read(cx).text();
        let held = self.files().iter().find(|file| file.path == self.picked).and_then(|file| file.text.as_deref());
        let drafting = matches!(&self.editor, Reading::Ready(editor) if editor.drafting());
        // (A binary file has no text to send; what the box holds isn't a change.)
        if drafting || held.is_none_or(|held| plain(held) == text) {
            return;
        }
        self.problem = None;
        self.keeping_file = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            this.update(cx, |this, cx| this.keep_file_now(cx)).ok();
        }));
    }

    /// The shown file's text, sent now, if it was typed in.
    fn keep_file_now(&mut self, cx: &mut Context<Self>) {
        if self.keeping_file.take().is_none() || self.picked == SKILL_MD {
            return;
        }
        let (path, text) = (self.picked.clone(), self.file_text.read(cx).text().to_owned());
        self.queue.retain(|queued| !matches!(queued, Queued::Act(EditorAct::EditFile { path: each, .. }, _) if *each == path));
        self.queue.push_back(Queued::Act(EditorAct::EditFile { path, text }, After::Keep));
        self.send_next(cx);
    }

    /// A change, after what's typed (sent first, so nothing typed is lost).
    fn act(&mut self, act: EditorAct, after: After, cx: &mut Context<Self>) {
        if self.keeping.is_some() && !matches!(act, EditorAct::Save(_) | EditorAct::Draft { .. } | EditorAct::Discard { .. }) {
            self.keep_now(cx);
        }
        self.keeping = None;
        self.keep_file_now(cx);
        self.problem = None;
        self.queue.push_back(Queued::Act(act, after));
        self.send_next(cx);
    }

    /// Sends the next change, made to the version the box said last.
    fn send_next(&mut self, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let Reading::Ready(editor) = &self.editor else { return };
        let Some(queued) = self.queue.pop_front() else { return };
        let (act, after) = match queued {
            Queued::Fields => (EditorAct::Update(self.fields(cx)), After::Keep),
            Queued::Act(act, after) => (act, after),
        };
        self.sending = true;
        let (client, skill, version) = (self.client.clone(), self.skill.clone(), editor.version.clone());
        let send = cx.background_executor().spawn(async move { client.skill_editor_act(skill.as_deref(), &version, &act) });
        cx.spawn(async move |this, cx| {
            let answer = send.await;
            this.update(cx, |this, cx| {
                this.sending = false;
                this.answered(answer, after, cx);
                this.send_next(cx);
            })
            .ok();
        })
        .detach();
        cx.notify();
    }

    fn answered(&mut self, answer: kuvo_box::Result<SkillEditor>, after: After, cx: &mut Context<Self>) {
        match answer {
            Ok(editor) => match after {
                After::Close => {
                    self.queue.clear();
                    cx.emit(EditorEvent::Closed);
                }
                After::Saved => {
                    self.queue.clear();
                    self.take(editor, false, cx);
                    cx.emit(EditorEvent::Saved);
                }
                After::Pick(path) => {
                    self.take(editor, false, cx);
                    self.pick(path, cx);
                }
                After::Keep => self.take(editor, false, cx),
                After::Refill => self.take(editor, true, cx),
            },
            Err(error) => {
                self.problem = Some(kuvo_box::accounts::said(&error));
                self.lock_fields(matches!(&self.editor, Reading::Ready(editor) if editor.drafting()), cx);
                // (Changed elsewhere meanwhile, or refused as it stands: what's queued was made to
                // what the box held then. Its version read again, what's typed stays.)
                if matches!(&error, kuvo_box::Error::Refused(refusal) if refusal.status == 409) {
                    self.queue.clear();
                    self.read_again(false, cx);
                }
                cx.notify();
            }
        }
    }

    // ---- The name ----

    fn check_name_soon(&mut self, cx: &mut Context<Self>) {
        let name = self.name.read(cx).text().trim().to_owned();
        if name.is_empty() || self.skill.as_deref() == Some(name.as_str()) {
            self.checking = None;
            self.check = None;
            return;
        }
        let (client, skill) = (self.client.clone(), self.skill.clone());
        self.checking = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(CHECK_AFTER).await;
            let asked = name.clone();
            let check = cx.background_executor().spawn(async move { client.check_skill_name(&asked, skill.as_deref()) }).await;
            this.update(cx, |this, cx| {
                // (Only what the name is now.)
                if this.name.read(cx).text().trim() == name {
                    this.check = check.ok();
                    cx.notify();
                }
            })
            .ok();
        }));
    }

    // ---- Drafting with an agent ----

    /// While an agent drafts it: read again as the box says it changed, shown as it's written,
    /// until it's done.
    fn follow(&mut self, cx: &mut Context<Self>) {
        if self.following {
            return;
        }
        self.following = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW_GAP).await;
                let asked = this.update(cx, |this, _| match &this.editor {
                    Reading::Ready(editor) if editor.drafting() => Some((this.client.clone(), this.skill.clone(), editor.version.clone())),
                    _ => None,
                });
                let Ok(Some((client, skill, version))) = asked else { break };
                let after = version.clone();
                let read = cx.background_executor().spawn(async move { client.skill_editor(skill.as_deref(), Some(&after)) }).await;
                let again = this.update(cx, |this, cx| {
                    // (Something else changed it meanwhile, as Stop does: what that said stays.)
                    let still = matches!(&this.editor, Reading::Ready(editor) if editor.version == version) && !this.sending;
                    match read {
                        Ok(editor) if still && (editor.version != version || !editor.drafting()) => this.take(editor, true, cx),
                        Ok(_) => {}
                        Err(error) => {
                            this.problem = Some(kuvo_box::accounts::said(&error));
                            cx.notify();
                        }
                    }
                    matches!(&this.editor, Reading::Ready(editor) if editor.drafting())
                });
                if !matches!(again, Ok(true)) {
                    break;
                }
            }
            this.update(cx, |this, _| this.following = false).ok();
        })
        .detach();
    }

    fn draft_with(&mut self, request: String, cx: &mut Context<Self>) {
        let Some(model) = self.model.clone() else { return };
        let fields = self.fields(cx);
        self.writing = false;
        // (Nothing typed meanwhile: the agent drafts from what's sent.)
        self.lock_fields(true, cx);
        self.act(EditorAct::Draft { fields, request, model }, After::Refill, cx);
    }

    fn ask_agent(&mut self, words: String, _: &mut Window, cx: &mut Context<Self>) {
        self.change.update(cx, |field, cx| field.set_text("", cx));
        self.asking = false;
        self.draft_with(words, cx);
    }

    fn run_id(&self) -> Option<String> {
        match &self.editor {
            Reading::Ready(editor) => editor.run_id.clone(),
            _ => None,
        }
    }

    fn model_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<crate::model_picker::ModelPicker>> {
        let offered = self.offered.clone()?;
        let (current, client, view, kept) = (self.model.clone(), self.client.clone(), cx.entity().downgrade(), cx.entity().downgrade());
        let catalog = Arc::new(crate::model_picker::Catalog::new(&offered, |_| true));
        Some(cx.new(|cx| {
            crate::model_picker::ModelPicker::new(
                catalog,
                offered.starred.clone(),
                current,
                Some(client),
                Rc::new(move |picked, _, cx| {
                    let Some(picked) = picked else { return };
                    view.update(cx, |this, cx| {
                        this.model = Some(picked);
                        cx.notify();
                    })
                    .ok();
                }),
                window,
                cx,
            )
            .on_starred(Rc::new(move |starred, cx| {
                kept.update(cx, |this, _| {
                    if let Some(offered) = &mut this.offered {
                        offered.starred = Some(starred);
                    }
                })
                .ok();
            }))
        }))
    }

    // ---- Files ----

    fn open_name_sheet(&mut self, renaming: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Reading::Ready(editor) = &self.editor else { return };
        let placeholder = editor.word("fileNamePlaceholder");
        let value = renaming.clone().unwrap_or_default();
        let field = cx.new(|cx| {
            let mut field = TextField::new(cx).mono().placeholder(placeholder);
            field.set_text(value, cx);
            field
        });
        cx.subscribe_in(&field, window, |this, _, event: &TextFieldEvent, window, cx| match event {
            TextFieldEvent::Submit(_) => this.name_sheet_done(window, cx),
            TextFieldEvent::Cancel => {
                this.name_sheet = None;
                cx.notify();
            }
            TextFieldEvent::Changed => cx.notify(),
        })
        .detach();
        window.focus(&field.read(cx).focus_handle(cx), cx);
        self.name_sheet = Some(NameSheet { renaming, field });
        cx.notify();
    }

    fn name_sheet_done(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Some(sheet) = self.name_sheet.take() else { return };
        let path = sheet.field.read(cx).text().trim().to_owned();
        if path.is_empty() {
            self.name_sheet = Some(sheet);
            return;
        }
        let act = match sheet.renaming {
            Some(from) if from == path => return cx.notify(),
            Some(from) => EditorAct::RenameFile { path: from, to: path.clone() },
            None => EditorAct::AddFile { path: path.clone(), text: Some(String::new()), data: None },
        };
        self.act(act, After::Pick(path), cx);
    }

    fn import_file(&mut self, cx: &mut Context<Self>) {
        let picked = crate::overlay::picking(cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: false, prompt: None }));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
            let read = cx.background_executor().spawn(async move { std::fs::read(&path) }).await;
            this.update(cx, |this, cx| match read {
                Ok(bytes) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                    this.act(EditorAct::AddFile { path: name.clone(), text: None, data: Some(data) }, After::Pick(name), cx);
                }
                Err(error) => {
                    this.problem = Some(error.to_string());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    // ---- The toolbar's buttons ----

    fn close(&mut self, cx: &mut Context<Self>) {
        self.leave(cx);
        cx.emit(EditorEvent::Closed);
    }

    /// The page is going: what's typed and not yet kept is sent on its own, each change made to
    /// the version the box holds then (read again if one still out changed it), so nothing's lost.
    pub fn leave(&mut self, cx: &mut Context<Self>) {
        let mut acts: Vec<EditorAct> = Vec::new();
        if self.keeping_file.take().is_some() && self.picked != SKILL_MD {
            self.queue.push_back(Queued::Act(EditorAct::EditFile { path: self.picked.clone(), text: self.file_text.read(cx).text().to_owned() }, After::Keep));
        }
        if self.keeping.take().is_some() || self.differs(cx) {
            self.queue.push_back(Queued::Fields);
        }
        let fields = self.fields(cx);
        for queued in std::mem::take(&mut self.queue) {
            acts.push(match queued {
                Queued::Fields => EditorAct::Update(fields.clone()),
                Queued::Act(act, _) => act,
            });
        }
        if acts.is_empty() {
            return;
        }
        let (client, skill) = (self.client.clone(), self.skill.clone());
        cx.background_executor()
            .spawn(async move {
                for act in acts {
                    for _ in 0..3 {
                        let Ok(held) = client.skill_editor(skill.as_deref(), None) else { break };
                        match client.skill_editor_act(skill.as_deref(), &held.version, &act) {
                            Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 409 => continue,
                            _ => break,
                        }
                    }
                }
            })
            .detach();
    }

    /// Cancel (a new one: let go of and closed) or Revert (yours: back to what's saved).
    fn let_go(&mut self, close: bool, cx: &mut Context<Self>) {
        self.keeping = None;
        self.keeping_file = None;
        self.queue.clear();
        let held = matches!(&self.editor, Reading::Ready(editor) if editor.held);
        if close && !held && !self.sending {
            cx.emit(EditorEvent::Closed);
            return;
        }
        let run = self.run_id();
        self.writing = false;
        self.asking = false;
        self.act(EditorAct::Discard { run }, if close { After::Close } else { After::Refill }, cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let fields = self.fields(cx);
        self.act(EditorAct::Save(fields), After::Saved, cx);
    }

    // ---- Drawing ----

    fn toolbar(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let drafting = editor.drafting();
        let status = match (&self.problem, &self.skill) {
            (Some(problem), _) => problem.clone(),
            (None, None) => editor.word("notSaved"),
            (None, Some(_)) if editor.held => editor.word("edited"),
            (None, Some(_)) => editor.word("saved"),
        };
        let offer_agent = !drafting && self.can_draft() && !self.invites(editor, cx) && !self.ask_bar_shown(editor);
        div()
            .flex_none()
            .h(px(52.))
            .px(space::S5)
            .border_b_1()
            .border_color(c.border)
            .flex()
            .items_center()
            .gap(space::S2)
            .child(Button::new("skill-editor-back", editor.word("back")).ghost().icon(IconName::ChevronLeft).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.close(cx))))
            .child(div().flex_1())
            .child(
                div()
                    .debug_selector(|| "skill-editor-status".into())
                    .min_w_0()
                    .truncate()
                    .mr(space::S2)
                    .text_ui(TypeSize::Caption)
                    .text_color(if self.problem.is_some() { c.danger } else { c.text_faint })
                    .child(status),
            )
            .when(offer_agent, |d| {
                d.child(Button::new("skill-editor-draft-with-agent", editor.word("draftWithAgent")).icon(IconName::Sparkle).size(ButtonSize::Small).on_click(cx.listener(|this, _, window, cx| {
                    this.asking = true;
                    this.picked = SKILL_MD.into();
                    this.preview = false;
                    window.focus(&this.change.read(cx).focus_handle(cx), cx);
                    cx.notify();
                })))
            })
            .map(|d| match &self.skill {
                Some(_) => d.when(editor.held, |d| d.child(Button::new("skill-editor-revert", editor.word("revert")).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.let_go(false, cx))))),
                None => d.child(Button::new("skill-editor-cancel", editor.word("cancel")).size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| this.let_go(true, cx)))),
            })
            .child(
                Button::new("skill-editor-save", editor.word(if self.skill.is_some() { "save" } else { "create" }))
                    .primary()
                    .size(ButtonSize::Small)
                    .disabled(!editor.ready || drafting || self.sending)
                    .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
            )
            .into_any_element()
    }

    /// Whether an agent can draft here: a model's offered.
    fn can_draft(&self) -> bool {
        self.model.is_some()
    }

    /// The agent's invitation fills the editor: nothing written yet, nor chosen to write it.
    fn invites(&self, editor: &SkillEditor, cx: &App) -> bool {
        let fields = self.fields(cx);
        !self.writing
            && !editor.drafting()
            && self.picked == SKILL_MD
            && fields.name.trim().is_empty()
            && fields.description.trim().is_empty()
            && fields.instructions.trim().is_empty()
            && editor.files.len() <= 1
    }

    /// The bar asking the agent for a change, under what it drafted.
    fn ask_bar_shown(&self, editor: &SkillEditor) -> bool {
        self.can_draft() && !editor.drafting() && self.picked == SKILL_MD && !self.preview && (self.asking || editor.draft_state == "drafted" || (editor.draft_state == "stopped" && editor.can_undo))
    }

    fn head(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let taken = self.check.as_ref().filter(|check| !check.valid || !check.available).map(|check| check.words.clone());
        let label = |words: String| div().text_ui(TypeSize::Small).medium().text_color(c.text).child(words);
        div()
            .flex()
            .flex_col()
            .gap(space::S5)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1)
                    .child(div().debug_selector(|| "skill-editor-name".into()).child(self.name.clone()))
                    .child(match taken {
                        Some(words) => div()
                            .debug_selector(|| "skill-editor-name-problem".into())
                            .flex()
                            .items_center()
                            .gap(space::S1_5)
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text)
                            .child(Icon::new(IconName::Warning).size(IconSize::XSmall).color(c.warning))
                            .child(words)
                            .into_any_element(),
                        None => div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(editor.word("scope")).into_any_element(),
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(label(editor.word("description")))
                    .child(div().debug_selector(|| "skill-editor-description".into()).child(self.description.clone()))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(editor.word("descriptionHelp"))),
            )
            .into_any_element()
    }

    fn files_column(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let row = |key: String, icon: IconName, label: String, depth: usize, on: bool, faint: bool| {
            div()
                .id(SharedString::from(key.clone()))
                .debug_selector(move || key.clone())
                .h(px(28.))
                .pl(px(8. + 16. * depth as f32))
                .pr(space::S2)
                .rounded(radius::NAV)
                .when(on, |d| d.bg(c.selected))
                .flex()
                .items_center()
                .gap(space::S2)
                .child(Icon::new(icon).size(IconSize::XSmall).color(if faint { c.text_faint } else { c.icon }))
                .child(div().min_w_0().truncate().text_ui(TypeSize::Small).text_color(if faint { c.text_muted } else { c.text }).when(on, |d| d.medium()).child(label))
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut folder: Option<String> = None;
        for file in &editor.files {
            let path = file.path.clone();
            let (label, depth) = match path.split_once('/') {
                Some((dir, rest)) if path != SKILL_MD => {
                    if folder.as_deref() != Some(dir) {
                        rows.push(row(format!("skill-editor-folder-{dir}"), IconName::FolderOpen, dir.to_owned(), 0, false, false).into_any_element());
                        folder = Some(dir.to_owned());
                    }
                    (rest.to_owned(), 1)
                }
                _ => {
                    folder = None;
                    (path.clone(), 0)
                }
            };
            let icon = if is_script(&path) { IconName::Terminal } else { IconName::File };
            let on = path == self.picked;
            let picked = path.clone();
            rows.push(
                row(format!("skill-editor-file-{path}"), icon, label, depth, on, false)
                    .cursor_pointer()
                    .when(!on, |d| d.hover(|s| s.bg(c.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.preview = false;
                        this.pick(picked.clone(), cx);
                    }))
                    .into_any_element(),
            );
        }
        let (new_file, import) = (editor.word("newFile"), editor.word("importFile"));
        let view = cx.entity().downgrade();
        let add = PopoverMenu::new(
            "skill-editor-add-file-menu",
            row("skill-editor-add-file".into(), IconName::Plus, editor.word("addFile"), 0, false, true).cursor_pointer().hover(|s| s.bg(c.hover)),
            move |_, cx| {
                let (view, other, new_file, import) = (view.clone(), view.clone(), new_file.clone(), import.clone());
                cx.new(|cx| {
                    Menu::new(cx)
                        .width(px(220.))
                        .entry(MenuEntry::new(new_file).icon(IconName::File).on_select(move |window, cx| {
                            view.update(cx, |this, cx| this.open_name_sheet(None, window, cx)).ok();
                        }))
                        .entry(MenuEntry::new(import).icon(IconName::FolderOpen).on_select(move |_, cx| {
                            other.update(cx, |this, cx| this.import_file(cx)).ok();
                        }))
                })
            },
        )
        .fill();
        div()
            .debug_selector(|| "skill-editor-files".into())
            .flex_none()
            .w(px(200.))
            .pt(px(4.))
            .flex()
            .flex_col()
            .gap(space::S1)
            .child(div().px(space::S2).pb(space::S1).text_ui(TypeSize::Caption).medium().text_color(c.text_muted).child(editor.word("files")))
            .children(rows)
            .child(add)
            .child(div().px(space::S2).pt(space::S3).text_ui(TypeSize::Caption).text_color(c.text_faint).child(editor.word("filesHelp")))
            .into_any_element()
    }

    fn segmented(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let shadow = cx.theme().card_shadow();
        let seg = |key: &'static str, label: String, on: bool| {
            div()
                .id(key)
                .debug_selector(move || key.into())
                .px(space::S3)
                .h(px(24.))
                .rounded(radius::SMALL)
                .cursor_pointer()
                .flex()
                .items_center()
                .text_ui(TypeSize::Small)
                .when(on, |d| d.bg(c.elevated).shadow(shadow.clone()).medium().text_color(c.text))
                .when(!on, |d| d.text_color(c.text_muted))
                .child(label)
        };
        div()
            .p(px(2.))
            .rounded(radius::NAV)
            .bg(c.element)
            .flex()
            .child(seg("skill-editor-write", editor.word("write"), !self.preview).on_click(cx.listener(|this, _, _, cx| {
                this.preview = false;
                cx.notify();
            })))
            .child(seg("skill-editor-preview", editor.word("preview"), self.preview).on_click(cx.listener(|this, _, _, cx| {
                this.preview = true;
                cx.notify();
            })))
            .into_any_element()
    }

    fn editor_card(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let skill_md = self.picked == SKILL_MD;
        let file = editor.files.iter().find(|file| file.path == self.picked).cloned();
        let header = div()
            .flex_none()
            .h(px(44.))
            .px(space::S4)
            .border_b_1()
            .border_color(c.border)
            .flex()
            .items_center()
            .gap(space::S3)
            .child(if skill_md {
                self.segmented(editor, cx)
            } else {
                let icon = if is_script(&self.picked) { IconName::Terminal } else { IconName::File };
                div()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(space::S2)
                    .child(Icon::new(icon).size(IconSize::XSmall).color(c.icon))
                    .child(div().debug_selector(|| "skill-editor-file-path".into()).min_w_0().truncate().text_mono(TypeSize::Small).text_color(c.text).child(self.picked.clone()))
                    .into_any_element()
            })
            .child(div().flex_1())
            .when(skill_md, |d| d.child(div().text_ui(TypeSize::Caption).text_color(c.text_faint).child(format!("{SKILL_MD} · {}", editor.word("markdown")))))
            .when(!skill_md && !editor.drafting(), |d| d.child(self.file_menu(editor, cx)));

        let strip = (editor.draft_state != "idle").then(|| editor.draft_words.clone()).flatten().map(|words| {
            let (icon, button): (AnyElement, Option<(&'static str, String)>) = match editor.draft_state.as_str() {
                "drafting" => (kuvo_ui::small::spinner("skill-editor-drafting", IconSize::XSmall, c.accent_text).into_any_element(), Some(("skill-editor-stop", editor.word("stop")))),
                "drafted" => (Icon::new(IconName::Sparkle).size(IconSize::XSmall).color(c.accent_text).into_any_element(), editor.can_undo.then(|| ("skill-editor-undo", editor.word("undoDraft")))),
                _ => (Icon::new(IconName::Warning).size(IconSize::XSmall).color(c.warning).into_any_element(), editor.can_undo.then(|| ("skill-editor-undo", editor.word("undoDraft")))),
            };
            div()
                .debug_selector(|| "skill-editor-strip".into())
                .flex_none()
                .px(space::S4)
                .py(space::S2)
                .bg(c.element)
                .border_b_1()
                .border_color(c.border)
                .flex()
                .items_center()
                .gap(space::S2)
                .child(icon)
                .child(div().flex_1().min_w_0().text_ui(TypeSize::Small).text_color(c.text).child(words))
                .children(button.map(|(key, label)| {
                    Button::new(key, label).ghost().size(ButtonSize::Small).on_click(cx.listener(move |this, _, _, cx| {
                        let run = this.run_id();
                        let act = if key == "skill-editor-stop" { EditorAct::Stop { run } } else { EditorAct::Undo { run } };
                        this.act(act, After::Refill, cx);
                    }))
                }))
        });

        let content: AnyElement = if !skill_md {
            match file.as_ref().and_then(|file| file.text.as_ref()) {
                Some(_) => div().debug_selector(|| "skill-editor-file-text".into()).child(self.file_text.clone()).into_any_element(),
                None => div().text_ui(TypeSize::Small).text_color(c.text_muted).child(editor.word("binary")).into_any_element(),
            }
        } else if self.invites(editor, cx) {
            self.invitation(editor, cx)
        } else if self.preview {
            let text = self.instructions.read(cx).text().to_owned();
            div().debug_selector(|| "skill-editor-rendered".into()).max_w(px(680.)).text_ui(TypeSize::Body).text_color(c.text).child(Markdown::new("skill-editor-rendered-md", &text).wrap_code()).into_any_element()
        } else {
            div().debug_selector(|| "skill-editor-instructions".into()).max_w(px(680.)).child(self.instructions.clone()).into_any_element()
        };

        let ask_bar = self.ask_bar_shown(editor).then(|| {
            div()
                .debug_selector(|| "skill-editor-ask".into())
                .mx(space::S4)
                .mb(space::S4)
                .h(px(40.))
                .px(space::S3)
                .rounded(radius::POPOVER)
                .bg(c.surface)
                .border_1()
                .border_color(c.border_strong)
                .flex()
                .items_center()
                .gap(space::S2)
                .child(Icon::new(IconName::Sparkle).size(IconSize::XSmall).color(c.text_faint))
                .child(div().flex_1().min_w_0().child(self.change.clone()))
                .child(Button::icon_only("skill-editor-ask-send", IconName::Send, editor.word("draft")).ghost().size(ButtonSize::Small).disabled(self.change.read(cx).text().trim().is_empty() || self.sending).on_click(cx.listener(|this, _, window, cx| {
                    let words = this.change.read(cx).text().trim().to_owned();
                    if !words.is_empty() {
                        this.ask_agent(words, window, cx);
                    }
                })))
        });

        div()
            .debug_selector(|| "skill-editor-card".into())
            .w_full()
            .min_h(px(480.))
            .rounded(radius::CARD)
            .bg(c.card)
            .border_1()
            .border_color(c.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .children(strip)
            .child(div().flex_1().px(space::S8).py(space::S6).child(content))
            .children(ask_bar)
            .into_any_element()
    }

    /// Rename… and Delete File…, for the file shown.
    fn file_menu(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let (rename, delete, path) = (editor.word("renameFile"), editor.word("deleteFile"), self.picked.clone());
        let view = cx.entity().downgrade();
        PopoverMenu::button("skill-editor-file-menu", Button::icon_only("skill-editor-file-more", IconName::More, editor.word("files")).ghost().size(ButtonSize::Small), move |_, cx| {
            let (renaming, deleting, rename, delete, path) = (view.clone(), view.clone(), rename.clone(), delete.clone(), path.clone());
            let gone = path.clone();
            cx.new(|cx| {
                Menu::new(cx)
                    .width(px(200.))
                    .entry(MenuEntry::new(rename).on_select(move |window, cx| {
                        renaming.update(cx, |this, cx| this.open_name_sheet(Some(path.clone()), window, cx)).ok();
                    }))
                    .entry(MenuEntry::new(delete).destructive().on_select(move |window, cx| {
                        deleting
                            .update(cx, |this, cx| {
                                this.deleting = Some(gone.clone());
                                window.focus(&this.sheet_focus, cx);
                                cx.notify();
                            })
                            .ok();
                    }))
            })
        })
        .align_right()
        .into_any_element()
    }

    /// Nothing written yet: describe it, and an agent drafts it here; or start writing.
    fn invitation(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> AnyElement {
        let c = cx.theme().colors.clone();
        let asked = self.request.read(cx).text().trim().to_owned();
        let choose: AnyElement = match (&self.offered, &self.model) {
            (Some(offered), Some(model)) => {
                let shown = offered.models.iter().find(|each| each.is(model));
                let name = shown.map(|each| each.name.clone()).unwrap_or_else(|| model.id.clone());
                let mark = shown.and_then(|each| {
                    let (_, path) = kuvo_ui::icon::provider_mark(&each.provider_id)?;
                    Some(kuvo_ui::icon::Mark::new(path).icon_size(IconSize::XSmall).color(kuvo_ui::icon::provider_mark_color(&each.provider_id).unwrap_or(c.icon)).into_any_element())
                });
                let chip = div()
                    .id("skill-editor-model")
                    .debug_selector(|| "skill-editor-model".into())
                    .h(px(28.))
                    .px(space::S2)
                    .rounded(radius::NAV)
                    .border_1()
                    .border_color(c.border_strong)
                    .cursor_pointer()
                    .hover(|s| s.bg(c.hover))
                    .flex()
                    .items_center()
                    .gap(space::S1_5)
                    .child(mark.unwrap_or_else(|| Icon::new(IconName::Bot).size(IconSize::XSmall).color(c.icon).into_any_element()))
                    .child(div().text_ui(TypeSize::Small).text_color(c.text).child(name))
                    .child(Icon::new(IconName::ChevronDown).size(IconSize::XSmall).color(c.text_faint));
                let view = cx.entity().downgrade();
                PopoverMenu::view("skill-editor-model-menu", chip, move |window, cx| {
                    view.update(cx, |this, cx| this.model_picker(window, cx)).ok().flatten().expect("the models offered open their picker")
                })
                .with_handle(self.model_menu.clone())
                .into_any_element()
            }
            (Some(_), None) => div().debug_selector(|| "skill-editor-unavailable".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(editor.word("draftUnavailable")).into_any_element(),
            (None, _) => div().into_any_element(),
        };
        div()
            .debug_selector(|| "skill-editor-invite".into())
            .size_full()
            .pt(px(40.))
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(520.))
                    .flex()
                    .flex_col()
                    .gap(space::S3)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(Icon::new(IconName::Sparkle).size(IconSize::Medium).color(c.accent_text))
                            .child(div().text_ui(TypeSize::Body).medium().text_color(c.text).child(editor.word("draftInvite"))),
                    )
                    .child(div().debug_selector(|| "skill-editor-request".into()).child(self.request.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(space::S2)
                            .child(choose)
                            .child(div().flex_1())
                            .child(
                                Button::new("skill-editor-draft", editor.word("draft"))
                                    .primary()
                                    .icon(IconName::Sparkle)
                                    .size(ButtonSize::Small)
                                    .disabled(asked.is_empty() || !self.can_draft() || self.sending)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let words = this.request.read(cx).text().trim().to_owned();
                                        if !words.is_empty() {
                                            this.draft_with(words, cx);
                                        }
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .id("skill-editor-write-yourself")
                            .debug_selector(|| "skill-editor-write-yourself".into())
                            .pt(space::S4)
                            .cursor_pointer()
                            .text_ui(TypeSize::Caption)
                            .text_color(c.text_faint)
                            .hover(|s| s.text_color(c.text_muted))
                            .child(editor.word("writeYourself"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.writing = true;
                                window.focus(&this.instructions.read(cx).focus_handle(cx), cx);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn sheets(&self, editor: &SkillEditor, cx: &mut Context<Self>) -> Option<AnyElement> {
        let c = cx.theme().colors.clone();
        if let Some(path) = self.deleting.clone() {
            let button = editor.word("deleteFile").trim_end_matches('…').to_owned();
            let card = crate::settings::page::confirm_card(
                crate::settings::page::ConfirmIds { card: "skill-editor-delete-file", cancel: "skill-editor-delete-cancel", go: "skill-editor-delete-go", calm: false },
                &self.sheet_focus,
                (editor.word("deleteFileConfirm"), path.clone(), button),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.deleting = None;
                    cx.notify();
                }),
                cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        this.deleting = None;
                        cx.notify();
                    }
                }),
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.deleting = None;
                    this.act(EditorAct::DeleteFile { path: path.clone() }, After::Pick(SKILL_MD.into()), cx);
                }),
                cx,
            );
            let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
                this.deleting = None;
                cx.notify();
            });
            return Some(crate::settings::page::sheet(card, dismiss, cx));
        }
        let sheet = self.name_sheet.as_ref()?;
        let renaming = sheet.renaming.is_some();
        let title = if renaming { editor.word("renameFile") } else { editor.word("newFile") };
        let go = if renaming { editor.word("renameFile") } else { editor.word("addFile") }.trim_end_matches('…').to_owned();
        let empty = sheet.field.read(cx).text().trim().is_empty();
        let card = div()
            .debug_selector(|| "skill-editor-name-sheet".into())
            .w(px(440.))
            .max_w_full()
            .rounded(radius::CARD)
            .bg(c.elevated)
            .border_1()
            .border_color(c.border)
            .shadow(cx.theme().elevated_shadow())
            .flex()
            .flex_col()
            .child(div().px(space::S5).py(space::S4).border_b_1().border_color(c.border).text_ui(TypeSize::Body).medium().text_color(c.text).child(title.trim_end_matches('…').to_owned()))
            .child(
                div()
                    .px(space::S5)
                    .py(space::S4)
                    .flex()
                    .flex_col()
                    .gap(space::S1_5)
                    .child(div().text_ui(TypeSize::Small).medium().text_color(c.text).child(editor.word("fileName")))
                    .child(div().debug_selector(|| "skill-editor-file-name".into()).child(sheet.field.clone()))
                    .child(div().text_ui(TypeSize::Caption).text_color(c.text_muted).child(editor.word("fileLimit"))),
            )
            .child(
                div()
                    .px(space::S5)
                    .py(space::S3)
                    .border_t_1()
                    .border_color(c.border)
                    .flex()
                    .justify_end()
                    .gap(space::S2)
                    .child(Button::new("skill-editor-name-cancel", editor.word("cancel")).on_click(cx.listener(|this, _, _, cx| {
                        this.name_sheet = None;
                        cx.notify();
                    })))
                    .child(Button::new("skill-editor-name-go", go).primary().disabled(empty).on_click(cx.listener(|this, _, window, cx| this.name_sheet_done(window, cx)))),
            )
            .into_any_element();
        let dismiss = crate::overlay::closing(cx, |this: &mut Self, _, cx| {
            this.name_sheet = None;
            cx.notify();
        });
        Some(crate::settings::page::sheet(card, dismiss, cx))
    }
}

/// Text as a field keeps it: its line ends `\n`.
fn plain(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// A file agents run rather than read.
fn is_script(path: &str) -> bool {
    matches!(path.rsplit_once('.').map(|(_, ext)| ext), Some("sh" | "bash" | "zsh" | "py" | "js" | "mjs" | "ts" | "rb" | "ps1" | "pl"))
}

impl Render for SkillEditorView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        let editor = match &self.editor {
            Reading::Ready(editor) => editor.clone(),
            Reading::Failed(why) => {
                let why = why.clone();
                return div()
                    .debug_selector(|| "skill-editor".into())
                    .size_full()
                    .bg(c.surface)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(space::S3)
                    .child(div().debug_selector(|| "skill-editor-failed".into()).text_ui(TypeSize::Small).text_color(c.text_muted).child(why))
                    .child(Button::new("skill-editor-try-again", "Try Again").size(ButtonSize::Small).on_click(cx.listener(|this, _, _, cx| {
                        this.editor = Reading::NotYet;
                        this.read(cx);
                        cx.notify();
                    })))
                    .into_any_element();
            }
            Reading::NotYet => return div().debug_selector(|| "skill-editor".into()).size_full().bg(c.surface).into_any_element(),
        };
        let toolbar = self.toolbar(&editor, cx);
        let head = self.head(&editor, cx);
        let card = self.editor_card(&editor, cx);
        let files = self.files_column(&editor, cx);
        let sheet = self.sheets(&editor, cx);
        let body = div()
            .w_full()
            .max_w(px(1100.))
            .flex()
            .gap(space::S8)
            .child(files)
            .child(div().flex_1().min_w_0().flex().flex_col().gap(space::S6).child(head).child(card));
        div()
            .debug_selector(|| "skill-editor".into())
            .relative()
            .size_full()
            .min_w_0()
            .bg(c.surface)
            .flex()
            .flex_col()
            .child(toolbar)
            .child(
                div()
                    .id("skill-editor-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(div().w_full().flex().justify_center().px(space::S8).pt(space::S6).pb(px(48.)).child(body)),
            )
            .children(sheet)
            .into_any_element()
    }
}
