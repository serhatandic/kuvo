//! A session's project being put on the computer it runs on (a sandbox), said over its composer
//! as its box words it (`project` on its page): getting it ready, the choice to copy its `.env`
//! files, what's in the way, and its changes brought back to this computer. A card where the person
//! has something to decide or fix; a line otherwise. Each action is one call to this computer's
//! own box, which forwards it.

use gpui::{AnyElement, App, AppContext as _, Context, Entity, EventEmitter, InteractiveElement as _, IntoElement as _, ParentElement as _, SharedString, Styled as _, Task, div};
use kuvo_box::BoxClient;
use kuvo_box::project_place::{Action, Project, Shown};
use kuvo_ui::small::{Checkbox, spinner};
use kuvo_ui::theme::space;
use kuvo_ui::{ActiveTheme as _, Button, ButtonSize, IconSize, Notice, Said, Tone};

/// The person asked to add an SSH key that bots may use (`add_key`): the Vault opens.
pub struct AddKey;

/// The project as its box last said it, and what's asked of it meanwhile.
pub struct ProjectPlace {
    nearest: BoxClient,
    live: bool,
    project: Option<Project>,
    /// The action under way (its notice's id), until its box has answered.
    asking: Option<(&'static str, Task<()>)>,
    /// The `.env` box as the person ticked it, until its box says it was asked.
    ticked: Option<bool>,
    /// What was asked couldn't be: said until the next ask.
    refused: Option<String>,
}

impl EventEmitter<AddKey> for ProjectPlace {}

impl ProjectPlace {
    pub fn new(nearest: BoxClient, live: bool) -> ProjectPlace {
        ProjectPlace { nearest, live, project: None, asking: None, ticked: None, refused: None }
    }

    /// What its box says now (none: it wasn't put anywhere).
    pub fn set(&mut self, project: Option<Project>, cx: &mut Context<Self>) {
        if self.project == project {
            return;
        }
        // (Once its box no longer asks, the box's own word stands.)
        if project.as_ref().and_then(|project| project.env.as_ref()).and_then(|env| env.shown.as_ref()).is_none() {
            self.ticked = None;
        }
        self.project = project;
        cx.notify();
    }

    pub fn project(&self) -> Option<&Project> {
        self.project.as_ref()
    }

    /// Does what `action` names: the Vault for a key, else asks its box.
    pub fn act(&mut self, id: &'static str, action: &str, copy: Option<bool>, cx: &mut Context<Self>) {
        if action == "add_key" {
            cx.emit(AddKey);
            return;
        }
        let Some(project) = self.project.clone() else { return };
        if self.asking.is_some() {
            return;
        }
        if action == "copy_env" {
            self.ticked = copy;
        }
        self.refused = None;
        let client = self.nearest.clone();
        let action = action.to_owned();
        let ask = move || if action == "bring_back" { client.bring_back(&project) } else { client.placement_action(&project, &action, copy) };
        if !self.live {
            let done = ask();
            self.answered(done, cx);
            return;
        }
        self.asking = Some((id, cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(async move { ask() }).await;
            this.update(cx, |this, cx| this.answered(done, cx)).ok();
        })));
        cx.notify();
    }

    fn answered(&mut self, done: kuvo_box::Result<()>, cx: &mut Context<Self>) {
        self.asking = None;
        if let Err(error) = done {
            self.ticked = None;
            self.refused = Some(error.to_string());
        }
        cx.notify();
    }
}

pub fn new(nearest: BoxClient, live: bool, cx: &mut App) -> Entity<ProjectPlace> {
    cx.new(|_| ProjectPlace::new(nearest, live))
}

/// What's said over the composer: its lines, and its cards over it. Each found by its id
/// (`project-place`, `project-env`, `project-bring-back`), its action as `{id}-action`, the `.env`
/// box as `project-env-copy`.
pub fn said(place: &Entity<ProjectPlace>, cx: &App) -> (Vec<Said>, Vec<AnyElement>) {
    let shown = place.read(cx);
    let (mut lines, mut cards) = (Vec::new(), Vec::new());
    let Some(project) = shown.project.as_ref() else { return (lines, cards) };
    for (id, said) in project.said() {
        let under_way = match id {
            "project-place" => !matches!(project.state.as_str(), "ready" | "failed" | "cancelled"),
            "project-bring-back" => project.bring_back.as_ref().is_some_and(|bring| matches!(bring.state.as_str(), "fetching" | "applying")),
            _ => false,
        };
        let busy = shown.asking.as_ref().is_some_and(|(asking, _)| *asking == id);
        let tone = tone(&said.tone);
        if id == "project-env" {
            cards.push(env_card(place, said, shown.ticked.unwrap_or(false), busy, cx));
            continue;
        }
        let action = said.action.as_ref().map(|action| button(place, id, action, busy));
        let leading = under_way.then(|| spinner(SharedString::from(format!("{id}-spinner")), IconSize::Nav, cx.theme().colors.text_muted));
        if said.card {
            let mut notice = Notice::said(id, tone, said.words.clone()).callout();
            if let Some(leading) = leading {
                notice = notice.leading(leading);
            }
            if let Some(action) = action {
                notice = notice.trailing(action);
            }
            cards.push(div().pb(space::S2).child(notice).into_any_element());
        } else {
            let mut line = Said::new(id, tone, said.words.clone());
            if let Some(leading) = leading {
                line = line.leading(leading);
            }
            if let Some(action) = action {
                line = line.trailing(action);
            }
            lines.push(line);
        }
    }
    if let Some(why) = shown.refused.clone() {
        lines.push(Said::new("project-refused", Tone::Warning, why));
    }
    (lines, cards)
}

/// The choice to copy its `.env` files: a card, its box unticked until the person ticks it.
fn env_card(place: &Entity<ProjectPlace>, said: &Shown, ticked: bool, busy: bool, _cx: &App) -> AnyElement {
    let label = said.action.as_ref().map_or_else(|| SharedString::from("Also copy .env files"), |action| SharedString::from(action.label.clone()));
    let place = place.downgrade();
    let copy = Checkbox::new("project-env-copy", ticked).label(label).disabled(busy).on_change(move |copy, _, cx| {
        place.update(cx, |place, cx| place.act("project-env", "copy_env", Some(copy), cx)).ok();
    });
    div().pb(space::S2).child(Notice::said("project-env", tone(&said.tone), said.words.clone()).callout().below(copy)).into_any_element()
}

fn button(place: &Entity<ProjectPlace>, id: &'static str, action: &Action, busy: bool) -> AnyElement {
    let place = place.downgrade();
    let selector = format!("{id}-action");
    let which = action.id.clone();
    div()
        .debug_selector({
            let selector = selector.clone();
            move || selector
        })
        .flex_none()
        .child(Button::new(SharedString::from(selector), action.label.clone()).ghost().size(ButtonSize::Small).disabled(busy).loading(busy).on_click(move |_, _, cx| {
            place.update(cx, |place, cx| place.act(id, &which, None, cx)).ok();
        }))
        .into_any_element()
}

fn tone(tone: &str) -> Tone {
    match tone {
        "error" => Tone::Error,
        "warning" => Tone::Warning,
        "success" => Tone::Success,
        _ => Tone::Info,
    }
}
