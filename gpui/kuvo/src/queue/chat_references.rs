//! Draws the items resolved against the conversation's queue. Each mention keeps its status
//! and number. A paragraph or bullet with one or two mentions also shows their titles.
//! Work Queue steps always show the full chip. Hover for the card, click to open the item.
use std::{borrow::Cow, cell::RefCell, collections::{BTreeSet, HashMap, HashSet}, rc::Rc, sync::LazyLock, time::{Duration, Instant}};

use gpui::{AnyElement, App, Context, Entity, Task, Window};
use kuvo_box::{BoxClient, messages::{Content, Message}, work_queue::{Item, Mention, QueueSaid}};
use kuvo_ui::{chat_list::ChatListState, markdown::{self, Block, InlineItems, NamedItem}, selection::{ItemOverlay, ItemPart}};

use super::preview::Reference;

/// Only a new text can refresh an earlier chip.
const FRESH: Duration = Duration::from_secs(60);

/// How soon what the box couldn't say yet is asked again, and the longest between two times.
const AGAIN_FIRST: Duration = Duration::from_secs(2);
const AGAIN_MOST: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Read {
    busy: bool,
    /// How long it last waited to ask again (none: the box answered).
    waited: Option<Duration>,
    /// Keep positive and negative answers for the lifetime of this conversation.
    numbers: HashMap<u64, Rc<QueueSaid>>,
    checked: HashMap<u64, Instant>,
    /// An older box can only answer with its entire list.
    last_whole: Option<Instant>,
    /// Only the texts still in the transcript need their Markdown ranges.
    mentions: HashMap<String, Vec<Mention>>,
    /// What's drawn from the two above, made again as they change.
    items: Option<Rc<Items>>,
}

#[derive(Default)]
pub(crate) struct ChatReferences {
    owner: String,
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
        if self.owner != owner {
            *self = Self { owner: owner.to_owned(), ..Self::default() };
        }
        let mut read = self.read.borrow_mut();
        if read.busy { return; }
        let mut candidates = HashSet::new();
        let texts: Vec<Cow<str>> = texts.filter(|text| text.as_bytes().windows(2).any(|pair| pair[0] == b'#' && pair[1].is_ascii_digit()))
            .filter(|text| candidates.insert(text.clone()))
            .collect();
        let before = read.mentions.len();
        read.mentions.retain(|text, _| candidates.contains(text.as_str()));
        let wanted: Vec<String> = texts.into_iter().filter(|text| !read.mentions.contains_key(text.as_ref())).map(Cow::into_owned).collect();
        if wanted.is_empty() {
            if read.mentions.len() != before { read.items = made(&read, client, live); }
            return;
        }
        let (known, whole) = (read.checked.clone(), read.last_whole);
        let now = cx.background_executor().now();
        if !live {
            read.take(resolve(client, owner, wanted, known, whole, now), now);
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
            let answer = cx.background_executor().spawn(async move { resolve(&asked, &owner, wanted, known, whole, now) }).await;
            let again = this.update(cx, |_, cx| {
                let mut read = read.borrow_mut();
                read.take(answer, cx.background_executor().now());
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

#[derive(Default)]
struct Answer {
    texts: HashMap<String, Vec<Mention>>,
    views: Vec<(Vec<u64>, QueueSaid)>,
    whole: bool,
    retry: bool,
    later: Option<Duration>,
}

impl Read {
    fn take(&mut self, answer: Answer, now: Instant) {
        if answer.whole { self.last_whole = Some(now); }
        for (numbers, view) in answer.views {
            let view = Rc::new(view);
            for n in numbers {
                self.numbers.insert(n, view.clone());
                self.checked.insert(n, now);
            }
        }
        self.waited = if answer.retry {
            Some(self.waited.map_or(AGAIN_FIRST, |waited| (waited * 2).min(AGAIN_MOST)))
        } else {
            answer.later
        };
        if self.waited.is_none() {
            self.mentions.extend(answer.texts);
        }
    }
}

fn made(read: &Read, client: &BoxClient, live: bool) -> Option<Rc<Items>> {
    (!read.numbers.is_empty()).then(|| Rc::new(Items {
        numbers: read.numbers.clone(), mentions: read.mentions.clone(), client: client.clone(), live,
    }))
}

/// The items a conversation names, as its queue has them: how each reads in the text it's named in,
/// and its chip.
pub struct Items {
    numbers: HashMap<u64, Rc<QueueSaid>>,
    mentions: HashMap<String, Vec<Mention>>,
    client: BoxClient,
    live: bool,
}

impl Items {
    fn numbered(&self, number: u64) -> Option<&Item> {
        self.numbers.get(&number)?.items.iter().find(|item| item.number == Some(number))
    }

    /// The items `text` names that the queue has, in order, each where its chip goes.
    fn named(&self, text: &str) -> Vec<NamedItem> {
        let Some(mentions) = self.mentions.get(text) else { return Vec::new() };
        super::references::ranges(text, mentions).into_iter().filter_map(|(range, mention)| {
            let item = self.numbered(mention.number)?;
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
        Some(Reference::new(self.numbered(number)?.clone(), self.numbers.get(&number)?.clone(), self.client.clone(), self.live))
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

/// Use the box's own Markdown parser without sending every revision of streaming text to it.
fn resolve(client: &BoxClient, owner: &str, wanted: Vec<String>, known: HashMap<u64, Instant>, whole: Option<Instant>, now: Instant) -> Answer {
    static PARSER: LazyLock<kuvo_protocol::queue_mentions::Mentions> = LazyLock::new(kuvo_protocol::queue_mentions::Mentions::new);
    let mut answer = Answer::default();
    let mut missing = BTreeSet::new();
    for text in wanted {
        let mentions = PARSER.in_chat(&text).into_iter().map(|m| {
            let number = u64::from(m.number);
            if known.get(&number).is_none_or(|at| now.saturating_duration_since(*at) > FRESH) {
                missing.insert(number);
            }
            Mention { start: m.start, end: m.end, number, item: m.item }
        }).collect();
        answer.texts.insert(text, mentions);
    }
    if missing.is_empty() { return answer; }
    if let Some(last) = whole && now < last + FRESH {
        answer.later = Some(last + FRESH - now);
        return answer;
    }
    let missing = missing.into_iter().collect::<Vec<_>>();
    for numbers in missing.chunks(50) {
        let read = client.work_queue_items(owner, numbers);
        answer.whole = !client.advertises("work-queue.items");
        let mut view = match read {
            Ok(view) => view,
            Err(error) => {
                answer.retry = error.not_now();
                break;
            }
        };
        if answer.whole {
            // The plain owner view also refreshes earlier chips. Only keep named rows.
            let mut all: HashSet<_> = known.into_keys().collect();
            all.extend(&missing);
            view.items.retain(|item| item.number.is_some_and(|n| all.contains(&n)));
            view.items.shrink_to_fit();
            view.removed = Vec::new();
            view.assignees = Vec::new();
            view.labels.retain(|label| view.items.iter().any(|item| item.labels.contains(&label.id)));
            view.owners.retain(|owner| view.items.iter().any(|item| item.owner == owner.owner));
            answer.views.push((all.into_iter().collect(), view));
            break;
        }
        answer.views.push((numbers.to_vec(), view));
    }
    answer
}

/// The items `text` names; none where the box can't say it just now.
pub(super) fn said_mentions(client: &BoxClient, text: &str) -> Option<Vec<Mention>> {
    match client.work_item_mentions(text) {
        Ok(mentions) => Some(mentions),
        Err(error) if error.not_now() => None,
        Err(_) => Some(Vec::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stand_in::{Replies, StandIn};
    use gpui::AppContext;

    #[gpui::test]
    fn a_second_text_about_the_same_items_sends_nothing(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.);
        stand_in.work_item_fixture("wqi_234", serde_json::json!({"owner":"ses_signup","title":"First"}), None);
        let client = BoxClient::new(stand_in.clone());
        let chat = cx.new(|_| ChatReferences::default());
        let say = |text: &str, cx: &mut gpui::TestAppContext| {
            chat.update(cx, |chat, cx| {
                chat.refresh(std::iter::once(Cow::Borrowed(text)), "ses_signup", &client, false, ChatListState::new(0, cx), cx);
            });
        };
        say("Check #234 and #231.", cx);
        let requests = || stand_in.seen().into_iter().filter(|r| r.path.starts_with("kuvo/work-queue")).collect::<Vec<_>>();
        let first = requests();
        say("Now #231 and #234", cx);
        say("Now #231 and #234 are ready.", cx);
        say("Another page", cx);
        say("Check #234 and #231.", cx);
        assert_eq!(requests().len(), first.len());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].path, "kuvo/work-queue?owner=ses_signup&glance=1&items=231,234");
        say("Issue #564, `#812` and [#516](https://example.com).", cx);
        assert_eq!(requests().len(), 1);

        say("Check #231 and #866666.", cx);
        assert_eq!(requests()[1].path, "kuvo/work-queue?owner=ses_signup&glance=1&items=866666");
        say("Again #866666 and #234.", cx);
        assert_eq!(requests().len(), 2);
        chat.read_with(cx, |chat, _| {
            let items = chat.items().unwrap();
            assert_eq!(items.title(866666), None);
            assert_eq!(items.title(234), Some("First"));
        });
        stand_in.work_item_fixture("wqi_234", serde_json::json!({"status":"done"}), None);
        cx.executor().advance_clock(Duration::from_secs(61));
        say("Again #866666 and #234.", cx);
        assert_eq!(requests().len(), 2, "no refresh of a resolved text");
        chat.update(cx, |chat, cx| {
            let both = ["Again #866666 and #234.", "Finished #234."].into_iter().map(Cow::Borrowed);
            chat.refresh(both, "ses_signup", &client, false, ChatListState::new(0, cx), cx);
            let items = chat.items().unwrap();
            assert_eq!(items.named("Again #866666 and #234.").len(), 1);
            assert_eq!(items.reference(234).unwrap().item.status, "done");
        });
        assert_eq!(requests().len(), 3);
        assert_eq!(requests()[2].path, "kuvo/work-queue?owner=ses_signup&glance=1&items=234");
    }

    #[gpui::test]
    fn sixty_new_numbers_open_no_follows(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.);
        let client = BoxClient::new(stand_in.clone());
        let chat = cx.new(|_| ChatReferences::default());
        cx.executor().allow_parking();
        for n in 100..160 {
            chat.update(cx, |chat, cx| {
                let messages = (100..=n).map(|i| Cow::Owned(format!("Check #{i}.")));
                chat.refresh(messages, "ses_signup", &client, true, ChatListState::new(0, cx), cx);
            });
            cx.executor().advance_clock(Duration::from_secs(1));
            cx.run_until_parked();
        }
        let calls = stand_in.seen();
        assert_eq!(calls.iter().filter(|r| r.path.starts_with("kuvo/work-queue?")).count(), 60);
        assert!(!calls.iter().any(|r| r.path.starts_with("kuvo/work-queue/events") || r.path.starts_with("kuvo/line")));
    }

    #[gpui::test]
    fn an_older_box_lists_a_conversation_at_most_once_a_minute(cx: &mut gpui::TestAppContext) {
        let stand_in = StandIn::at(Replies::Never, 1_794_650_000_000.);
        stand_in.older_queue();
        let client = BoxClient::new(stand_in.clone());
        let chat = cx.new(|_| ChatReferences::default());
        let say = |text: &str, cx: &mut gpui::TestAppContext| {
            chat.update(cx, |chat, cx| {
                chat.refresh(std::iter::once(Cow::Borrowed(text)), "ses_signup", &client, false, ChatListState::new(0, cx), cx);
            });
        };
        say("Check #231.", cx);
        say("And #234.", cx);
        let requests = || stand_in.seen_at("GET", "kuvo/work-queue");
        assert_eq!(requests().len(), 1);
        assert_eq!(requests()[0].path, "kuvo/work-queue?owner=ses_signup&glance=1");
        cx.executor().advance_clock(Duration::from_secs(61));
        say("And #234.", cx);
        assert_eq!(requests().len(), 2);
        chat.read_with(cx, |chat, _| {
            assert!(chat.items().unwrap().title(234).is_some());
        });
    }
}
