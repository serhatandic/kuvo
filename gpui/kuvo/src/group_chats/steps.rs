//! What a member did for one of its messages, opened from the message's row: read from its own
//! conversation as it's opened.
use super::chat::Chat;
use super::*;
use crate::entries::{self, Fold, TurnSteps};
use kuvo_ui::{MessageActions, StepCount, selection::Unit};

/// One message's steps.
enum Read {
    Reading,
    Ready(TurnSteps),
    Failed(String),
}

/// Those that were opened, by their message's row.
#[derive(Default)]
pub(super) struct Steps {
    read: HashMap<String, (Read, Option<Task<()>>)>,
    open: HashSet<Fold>,
}

impl Steps {
    fn opened(&self, key: &str) -> Option<&Read> {
        self.open.contains(&Fold::Turn(key.to_owned())).then(|| self.read.get(key).map(|(read, _)| read)).flatten()
    }

    pub(super) fn units(&self, key: &str) -> Vec<Unit> {
        match self.opened(key) {
            Some(Read::Ready(steps)) => entries::message_step_units(key, steps, &self.open),
            _ => Vec::new(),
        }
    }
}

impl Chat {
    fn toggle_step(&mut self, key: &str, fold: Fold, cx: &mut Context<Self>) {
        let opens = !self.steps.open.remove(&fold);
        if opens {
            self.steps.open.insert(fold.clone());
        }
        if opens && fold == Fold::Turn(key.to_owned()) {
            self.read_steps(key, cx);
        }
        self.steps_changed(key, cx);
    }

    /// (Each time they're opened: its turn may have gone on.)
    fn read_steps(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some((person, post)) = self.posted(key, cx) else { return };
        let (client, group_chat) = (self.client.clone(), self.data.read(cx).group_chat.clone());
        let read = move || client.group_steps(&person, &group_chat, &post);
        let before = self.steps.read.remove(key).map(|(read, _)| read).filter(|read| matches!(read, Read::Ready(_)));
        if !self.live {
            let read = took(read().map(TurnSteps::of_messages), before);
            self.steps.read.insert(key.to_owned(), (read, None));
            return;
        }
        let read = cx.background_executor().spawn(async move { read() });
        let row = key.to_owned();
        let task = cx.spawn(async move |chat, cx| {
            let read = read.await.map(TurnSteps::of_messages);
            chat.update(cx, |chat, cx| {
                let before = chat.steps.read.remove(&row).map(|(read, _)| read);
                chat.steps.read.insert(row.clone(), (took(read, before), None));
                chat.steps_changed(&row, cx);
            })
            .ok();
        });
        self.steps.read.insert(key.to_owned(), (before.unwrap_or(Read::Reading), Some(task)));
    }

    fn steps_changed(&mut self, key: &str, cx: &mut Context<Self>) {
        if let Some(ix) = self.rows.iter().position(|row| row.key() == key) {
            self.list.list_state().remeasure_items(ix..ix + 1);
        }
        cx.notify();
    }

    /// Who posted row `key`, and as what; none where that has no conversation to read.
    fn posted(&self, key: &str, cx: &App) -> Option<(Person, Post)> {
        let row = self.rows.iter().find(|row| row.key() == key)?;
        self.poster(row, self.data.read(cx).detail.as_ref()?)
    }

    /// `body` of row `key`, with what its member did under it once that's open, and the way to it in
    /// the message's row.
    pub(super) fn with_steps(&self, key: &str, body: AnyElement, view: &Entity<Self>, cx: &App) -> AnyElement {
        let fold = Fold::Turn(key.to_owned());
        let open = self.steps.open.contains(&fold);
        let toggle = {
            let (chat, key) = (view.clone(), key.to_owned());
            move |fold: Fold, cx: &mut App| chat.update(cx, |chat, cx| chat.toggle_step(&key, fold, cx))
        };
        let steps = self.steps.opened(key).map(|read| match read {
            Read::Reading => LoadingLabel::new(SharedString::from(format!("loading-{key}")), "Loading its steps…").flush().into_any_element(),
            Read::Ready(steps) if steps.is_empty() => note("No steps", cx).debug_selector(|| "group-chat-no-steps".into()).into_any_element(),
            Read::Ready(steps) => entries::message_steps(key, steps, &self.steps.open, toggle.clone(), &self.selection, cx),
            Read::Failed(why) => {
                let (chat, row) = (view.clone(), key.to_owned());
                let again = move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| chat.update(cx, |chat, cx| {
                    chat.read_steps(&row, cx);
                    chat.steps_changed(&row, cx);
                });
                CouldntLoad::new(SharedString::from(format!("failed-{key}")), "Its steps couldn’t be read.").then(why.clone()).on_retry(again).dense().into_any_element()
            }
        });
        let button = StepCount::new(SharedString::from(format!("steps-{key}")), None, open).small().on_click(move |_, _, cx| toggle(fold.clone(), cx));
        let actions = MessageActions::new(SharedString::from(format!("actions-{key}")), format!("row-{key}"), open, button.into_any_element());
        div()
            .relative()
            .child(col().gap(S2).child(body).children(steps.map(|steps| div().min_w_0().pl(WORDS).child(steps))))
            .child(div().absolute().left(WORDS).bottom(-entries::ACTIONS).h(entries::ACTIONS).child(actions))
            .into_any_element()
    }
}

/// (What was read before stays where it can't be read again.)
fn took(read: Result<TurnSteps>, before: Option<Read>) -> Read {
    match (read, before) {
        (Ok(steps), _) => Read::Ready(steps),
        (Err(_), Some(Read::Ready(before))) => Read::Ready(before),
        (Err(error), _) => Read::Failed(error.to_string()),
    }
}
