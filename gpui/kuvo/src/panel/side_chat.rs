//! A side chat tab: a session of its own beside the conversation in view (PROTOCOL.md, "Side
//! chats"), drawn as any conversation is: its transcript (messages, tool rows, asks), and the
//! conversation's composer under it. A new one's composer starts it beside the conversation, as a
//! new session's composer starts one, on the conversation's model until another's picked; from
//! then on the tab is that session's. Its agent reads the conversation as it is now, and works on
//! its own: the conversation goes on as it was.

use gpui::{AnyElement, App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render, Styled, Subscription, Window, div};
use kuvo_box::BoxClient;
use kuvo_box::messages::Where;
use kuvo_box::models::StartIn;
use kuvo_ui::theme::space;

use crate::composer::{Composer, ComposerEvent, Target};
use crate::conversation::ConversationView;

/// What a side chat tells the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideChatEvent {
    /// Its first message started its session: the tab is that session's from now on.
    Started(String),
}

enum Shown {
    /// Not started yet: the composer that starts it.
    New(Entity<Composer>),
    /// Its session.
    Session(Entity<ConversationView>),
}

pub struct SideChatView {
    /// The box of the computer its conversation is on: the side chat runs there too.
    client: BoxClient,
    live: bool,
    /// The conversation it's beside.
    main: String,
    shown: Shown,
    on_screen: bool,
    /// The name of the computer its conversation is on, as its model chip says it (none: here).
    on: Option<String>,
    /// The keyboard to come to its composer as it's next drawn.
    focus_field: bool,
    _composer: Option<Subscription>,
}

impl EventEmitter<SideChatEvent> for SideChatView {}

impl SideChatView {
    /// The side chat `session` beside `main`, or (none) a new one, started by its first message.
    pub fn new(client: BoxClient, live: bool, main: String, session: Option<String>, cx: &mut Context<Self>) -> SideChatView {
        let composer = cx.new(|cx| {
            let mut composer = Composer::new(client.clone(), Target::New(StartIn::Side(main.clone())), live && session.is_none(), cx);
            composer.set_docked(true, cx);
            composer.set_shown(false, cx);
            composer
        });
        let subscription = cx.subscribe(&composer, |this: &mut SideChatView, _, event: &ComposerEvent, cx| {
            if let ComposerEvent::Started { session, folder, written, files, sent, first, .. } = event {
                let first = (written.clone(), files.clone(), sent.clone(), first.clone());
                this.open(session.clone(), Some((folder.clone(), first)), cx);
                cx.emit(SideChatEvent::Started(session.clone()));
            }
        });
        let mut view = SideChatView { client, live, main, shown: Shown::New(composer), on_screen: false, on: None, focus_field: false, _composer: Some(subscription) };
        if let Some(session) = session {
            view.open(session, None, cx);
        }
        view
    }

    /// On the computer named `on` (none: this one), as its model chip says.
    pub fn on(mut self, on: Option<String>) -> Self {
        self.on = on;
        self
    }

    pub fn set_on(&mut self, on: Option<String>, cx: &mut Context<Self>) {
        if self.on != on {
            self.on = on.clone();
            if let Shown::Session(view) = &self.shown {
                view.read(cx).composer().clone().update(cx, |composer, cx| composer.set_session_on(None, on, cx));
            }
            cx.notify();
        }
    }

    /// Its session's view, with the first message it was started by (its words, files, what its box
    /// said of them, and the draft), given to its own composer.
    #[allow(clippy::type_complexity)]
    fn open(&mut self, session: String, started: Option<(Option<String>, (String, Vec<std::path::PathBuf>, Option<Result<kuvo_box::Sent, String>>, kuvo_box::Draft))>, cx: &mut Context<Self>) {
        let (client, live) = (self.client.clone(), self.live);
        let started_here = started.is_some();
        let folder = started.as_ref().and_then(|(folder, _)| folder.clone());
        let composer = cx.new(|cx| {
            let mut composer = Composer::in_folder(client.clone(), Target::Session { id: session.clone(), place: Where::Engine }, folder, live, cx);
            composer.set_delivery_box(kuvo_box::queue::DeliveryBox::new(client.clone(), None));
            composer.set_session_on(None, self.on.clone(), cx);
            composer.set_shown(self.on_screen, cx);
            if let Some((_, (written, files, sent, first))) = started {
                match sent {
                    Some(sent) => composer.take_sent(&written, files, sent, cx),
                    None => composer.queue_first(&session, first, files, cx),
                }
            }
            composer
        });
        let view = cx.new(|cx| ConversationView::new(client.clone(), &client, None, session, composer, live, cx));
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        self.shown = Shown::Session(view);
        self._composer = None;
        // (Started by its first message: the keyboard stays with the composer for the next.)
        self.focus_field = self.focus_field || started_here;
        #[cfg(feature = "stand-in")]
        if !self.live {
            self.read_at_once(cx);
        }
        cx.notify();
    }

    /// The conversation it's beside.
    pub fn main(&self) -> &str {
        &self.main
    }

    /// Its session, once it's started.
    pub fn session(&self, cx: &App) -> Option<String> {
        self.conversation().map(|view| view.read(cx).session().to_owned())
    }

    /// Its composer: the one that starts it, then its session's.
    pub fn composer(&self, cx: &App) -> Entity<Composer> {
        match &self.shown {
            Shown::New(composer) => composer.clone(),
            Shown::Session(view) => view.read(cx).composer().clone(),
        }
    }

    /// Its session's conversation, once it's started.
    pub fn conversation(&self) -> Option<&Entity<ConversationView>> {
        match &self.shown {
            Shown::Session(view) => Some(view),
            Shown::New(_) => None,
        }
    }

    /// The next message asks about `text`: quoted ahead of it, as a chip over the field, which
    /// takes the keyboard.
    pub fn quote(&mut self, text: &str, cx: &mut Context<Self>) {
        let composer = self.composer(cx);
        composer.update(cx, |composer, cx| composer.quote(text, cx));
        self.focus_field = true;
        cx.notify();
    }

    /// What its composer's next message replies to, as its chips show it.
    pub fn quoted(&self, cx: &App) -> Vec<String> {
        self.composer(cx).read(cx).quotes().iter().map(|quote| quote.text.clone()).collect()
    }

    /// Whether it's the tab on screen: its composer is the one shown, and (tests and shots, where
    /// nothing follows) it's read as it shows.
    pub fn set_shown(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        if self.on_screen == on_screen {
            return;
        }
        self.on_screen = on_screen;
        let composer = self.composer(cx);
        composer.update(cx, |composer, cx| composer.set_shown(on_screen, cx));
        #[cfg(feature = "stand-in")]
        if on_screen && !self.live {
            self.read_at_once(cx);
        }
    }

    /// Reads what it shows at once, on this thread, as its follows would hand it (tests and shots).
    #[cfg(feature = "stand-in")]
    pub fn read_at_once(&mut self, cx: &mut Context<Self>) {
        match &self.shown {
            Shown::New(composer) => composer.update(cx, |composer, cx| composer.read_at_once(cx)),
            Shown::Session(view) => {
                let session = view.read(cx).session().to_owned();
                let client = self.client.clone();
                let update = match crate::conversation::read_now(&client, &session) {
                    Ok(conversation) => kuvo_box::ConversationUpdate::Conversation(conversation),
                    Err(kuvo_box::Error::Refused(refusal)) if refusal.status == 404 => kuvo_box::ConversationUpdate::Gone(refusal),
                    Err(error) => kuvo_box::ConversationUpdate::Failed(error),
                };
                let asks = client.asks(&session).unwrap_or_default();
                let queue = view.read(cx).composer().read(cx).delivery_box().map_or_else(|| client.queue(&session), |delivery| delivery.queue(&session)).unwrap_or_default();
                view.update(cx, |view, cx| {
                    view.take(update, cx);
                    view.take_asks(asks, cx);
                    view.take_queue(queue, cx);
                    view.composer().clone().update(cx, |composer, cx| composer.read_at_once(cx));
                    view.bars().clone().update(cx, |bars, cx| bars.read_at_once(cx));
                });
            }
        }
        cx.notify();
    }
}

impl Focusable for SideChatView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.shown {
            Shown::New(composer) => composer.focus_handle(cx),
            Shown::Session(view) => view.focus_handle(cx),
        }
    }
}

impl Render for SideChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_field) {
            let field = self.composer(cx).read(cx).field().clone();
            window.focus(&field.focus_handle(cx), cx);
        }
        let body: AnyElement = match &self.shown {
            Shown::Session(view) => view.clone().into_any_element(),
            // Not started yet: what it's for, and the composer that starts it under it, as a new
            // conversation's.
            Shown::New(composer) => {
                let row = composer.update(cx, |composer, cx| {
                    let notices = composer.notices();
                    composer.row(notices, window, cx)
                });
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(super::changes::empty(
                        "Ask on the Side".to_owned(),
                        "A chat of its own beside this conversation. It reads the conversation as it is now, and the conversation carries on as it was.".to_owned(),
                        None,
                        cx,
                    )))
                    .child(div().debug_selector(|| "side-chat-composer".into()).flex_none().px(space::S4).pb(space::S5).child(crate::composer::dock::with_row(composer.clone(), row)))
                    .into_any_element()
            }
        };
        div().id("side-chat").debug_selector(|| "side-chat".into()).size_full().child(body)
    }
}
