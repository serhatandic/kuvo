//! Draws the items resolved against the conversation's queue. Each mention keeps its status
//! and number. A paragraph or bullet with one or two mentions also shows their titles.
//! Work Queue steps always show the full chip. Hover for the card, click to open the item.
use std::{borrow::Cow, cell::RefCell, collections::{HashMap, HashSet}, rc::Rc, time::Duration};

use gpui::{AnyElement, App, Context, Entity, Task, Window};
use kuvo_box::{BoxClient, messages::{Content, Message}, work_queue::{Item, Mention, QueueSaid}};
use kuvo_ui::{chat_list::ChatListState, markdown::{self, Block, InlineItems, NamedItem}, selection::{ItemOverlay, ItemPart}};

use super::preview::Reference;

/// How soon what the box couldn't say yet is asked again, and the longest between two times.
const AGAIN_FIRST: Duration = Duration::from_secs(2);
const AGAIN_MOST: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Read {
    busy: bool,
    /// How long it last waited to ask again (none: the box answered).
    waited: Option<Duration>,
    queue: Option<Rc<QueueSaid>>,
    /// What each text names. One the box couldn't say of yet isn't here, and is asked about again.
    mentions: HashMap<String, Vec<Mention>>,
    /// What's drawn from the two above, made again as they change.
    items: Option<Rc<Items>>,
}

#[derive(Default)]
pub(crate) struct ChatReferences {
    read: Rc<RefCell<Read>>,
    pending: Option<Task<()>>,
}

pub(crate) fn message_text(message: &Message) -> Vec<&str> {
    match message {
        Message::User(user) => vec![user.metadata.as_ref().and_then(|metadata| metadata.pointer("/kuvo/parts/words")).and_then(serde_json::Value::as_str)
            .or_else(|| user.read_parts.as_ref().map(|parts| parts.words.as_str())).unwrap_or(&user.text)],
        Message::Assistant(step) => step.content.iter().filter_map(|content| match content {
            Content::Text(text) => Some(text.as_str()),
            _ => None,
        }).collect(),
        _ => Vec::new(),
    }
}

impl ChatReferences {
    /// Reads what `texts` name (and the queue they name it in) from the box, when it hasn't yet.
    pub fn refresh<'a, V: 'static>(&mut self, texts: impl Iterator<Item = Cow<'a, str>>, owner: &str, client: &BoxClient, live: bool, list: ChatListState, cx: &mut Context<V>) {
        let mut read = self.read.borrow_mut();
        if read.busy { return; }
        let mut candidates = HashSet::new();
        let texts: Vec<Cow<str>> = texts.filter(|text| text.as_bytes().windows(2).any(|pair| pair[0] == b'#' && pair[1].is_ascii_digit()))
            .filter(|text| candidates.insert(text.clone()))
            .collect();
        let before = read.mentions.len();
        read.mentions.retain(|text, _| candidates.contains(text.as_str()));
        let wanted: Vec<String> = texts.into_iter().filter(|text| !read.mentions.contains_key(text.as_ref())).take(12).map(Cow::into_owned).collect();
        if wanted.is_empty() {
            if read.mentions.len() != before { read.items = made(&read, client, live); }
            return;
        }
        if !live {
            read.take(resolve(client, owner, wanted));
            read.items = made(&read, client, live);
            list.remeasure();
            return;
        }
        read.busy = true;
        drop(read);
        let owner = owner.to_owned();
        let client = client.clone();
        let read = self.read.clone();
        self.pending = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let asked = client.clone();
            let answer = cx.background_executor().spawn(async move { resolve(&asked, &owner, wanted) }).await;
            let again = this.update(cx, |_, cx| {
                let mut read = read.borrow_mut();
                read.waited = (!read.take(answer)).then(|| read.waited.map_or(AGAIN_FIRST, |waited| (waited * 2).min(AGAIN_MOST)));
                read.busy = read.waited.is_some();
                read.items = made(&read, &client, live);
                list.remeasure();
                cx.notify();
                read.waited
            }).ok().flatten();
            let Some(again) = again else { return };
            cx.background_executor().timer(again).await;
            // (Drawn again, it asks for what's still missing.)
            this.update(cx, |_, cx| {
                read.borrow_mut().busy = false;
                cx.notify();
            }).ok();
        }));
    }

    /// What draws the items named, once their queue is read.
    pub fn items(&self) -> Option<Rc<Items>> {
        self.read.borrow().items.clone()
    }
}

/// What the box answered: the conversation's queue and what each text names (none: it couldn't say
/// that just now).
type Answered = (Option<QueueSaid>, Vec<(String, Option<Vec<Mention>>)>);

impl Read {
    /// Takes what the box said, and leaves what it couldn't say as it was: unknown, never "names
    /// nothing". Whether it said it all.
    fn take(&mut self, (queue, mentions): Answered) -> bool {
        let whole = mentions.iter().all(|(_, said)| said.is_some());
        if whole || queue.is_some() {
            self.queue = queue.map(Rc::new);
        }
        self.mentions.extend(mentions.into_iter().filter_map(|(text, said)| Some((text, said?))));
        whole
    }
}

fn made(read: &Read, client: &BoxClient, live: bool) -> Option<Rc<Items>> {
    let queue = read.queue.clone()?;
    Some(Rc::new(Items { queue, mentions: read.mentions.clone(), client: client.clone(), live }))
}

/// The items a conversation names, as its queue has them: how each reads in the text it's named in,
/// and its chip.
pub struct Items {
    queue: Rc<QueueSaid>,
    mentions: HashMap<String, Vec<Mention>>,
    client: BoxClient,
    live: bool,
}

impl Items {
    fn numbered(&self, number: u64) -> Option<&Item> {
        self.queue.items.iter().find(|item| item.number == Some(number))
    }

    fn mentioned(&self, mention: &Mention) -> Option<&Item> {
        match mention.item.as_deref() {
            Some(id) => self.queue.items.iter().find(|item| item.id == id),
            None => self.numbered(mention.number),
        }
    }

    /// The items `text` names that the queue has, in order, each where its chip goes.
    fn named(&self, text: &str) -> Vec<NamedItem> {
        let Some(mentions) = self.mentions.get(text) else { return Vec::new() };
        super::references::ranges(text, mentions).into_iter().filter_map(|(range, mention)| {
            let item = self.mentioned(mention)?;
            let range = super::references::with_parentheses(text, range);
            Some(NamedItem { range, number: item.number.unwrap_or(mention.number), title: item.title.clone() })
        }).collect()
    }

    /// Markdown `text`, the items it names (outside code and links) as their chips' labels.
    pub fn parsed(&self, text: &str) -> Vec<Block> {
        markdown::parse_naming(text, &self.named(text))
    }

    /// Plain text `text` (yours), the items it names as their chips' labels.
    pub fn labeled<'a>(&self, text: &'a str) -> Cow<'a, str> {
        markdown::plain_naming(text, &self.named(text))
    }

    fn reference(&self, number: u64) -> Option<Reference> {
        Some(Reference::new(self.numbered(number)?.clone(), self.queue.clone(), self.client.clone(), self.live))
    }

    /// What draws the chips of the items named in Markdown or plain text, by their numbers.
    pub fn inline(self: &Rc<Self>) -> InlineItems {
        let items = self.clone();
        Rc::new(move |label, _: &App| {
            let reference = items.reference(label.number)?;
            let compact = label.compact();
            let open = open_item(reference.item.id.clone());
            let overlay: ItemOverlay = Rc::new(move |bounds: gpui::Bounds<gpui::Pixels>, part: ItemPart, _: &mut Window, cx: &mut App| reference.inline_chip(bounds.size, part, compact, open.clone(), cx));
            Some(overlay)
        })
    }

    /// Item `number`'s chip, as a Work Queue step's row shows it.
    pub fn row_chip(&self, number: u64, key: &str, cx: &App) -> Option<AnyElement> {
        let reference = self.reference(number)?;
        let open = open_item(reference.item.id.clone());
        Some(reference.row_chip(gpui::SharedString::from(format!("row-item-{key}")), move |window, cx| open(window, cx), cx))
    }

    /// Item `number`'s title, as its queue has it.
    pub fn title(&self, number: u64) -> Option<&str> {
        self.numbered(number).map(|item| item.title.as_str())
    }
}

/// Opens item `id` in the Work Queue, picked, from whichever window the click was in.
fn open_item(id: String) -> Rc<dyn Fn(&mut Window, &mut App)> {
    Rc::new(move |window, cx| {
        if let Some(workspace) = workspace_in(window, cx) {
            workspace.update(cx, |workspace, cx| workspace.open_queue_reference(&id, window, cx));
        }
    })
}

/// The workspace a window shows: the window itself, the app's home in it, or the home the app's
/// opening ([`crate::launch::Launch`]) turned into, as the app's own window is.
pub(crate) fn workspace_in(window: &mut Window, cx: &App) -> Option<Entity<crate::Workspace>> {
    if let Some(workspace) = window.root::<crate::Workspace>().flatten() {
        return Some(workspace);
    }
    let home = window.root::<crate::home::Home>().flatten()
        .or_else(|| window.root::<crate::launch::Launch>().flatten().and_then(|launch| launch.read(cx).home().cloned()))?;
    Some(home.read(cx).workspace().clone())
}

fn resolve(client: &BoxClient, owner: &str, wanted: Vec<String>) -> Answered {
    let queue = match client.work_queue_for_owner(owner) {
        Ok(queue) => Some(queue),
        Err(error) if error.not_now() => return (None, wanted.into_iter().map(|text| (text, None)).collect()),
        Err(_) => None,
    };
    let any = queue.as_ref().is_some_and(|queue| !queue.items.is_empty());
    let mentions = wanted.into_iter().map(|text| {
        let said = if any { said_mentions(client, &text) } else { Some(Vec::new()) };
        (text, said)
    }).collect();
    (queue, mentions)
}

/// The items `text` names; none where the box can't say it just now.
pub(super) fn said_mentions(client: &BoxClient, text: &str) -> Option<Vec<Mention>> {
    match client.work_item_mentions(text) {
        Ok(mentions) => Some(mentions),
        Err(error) if error.not_now() => None,
        Err(_) => Some(Vec::new()),
    }
}
