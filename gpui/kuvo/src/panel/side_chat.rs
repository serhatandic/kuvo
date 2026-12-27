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

use crate::composer::{Composer, ComposerEvent, SessionStart, Target};
use crate::conversation::ConversationView;

/// What a side chat tells the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideChatEvent {
    /// Its first message started its session: the tab is that session's from now on.
    Started(String),
    /// Its model's Sign In (or Install, Add Key): your accounts.
    Accounts(Option<crate::rings::Accounts>),
    /// The plans of the computer it runs on.
    Plans(crate::plan_list::PlansAsked),
    Integration { id: String, computer: String },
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
    /// This window's own box, whose delivery sends its messages, as a session's composer's do.
    home: BoxClient,
    live: bool,
    /// The conversation it's beside.
    main: String,
    shown: Shown,
    on_screen: bool,
    /// The key of the computer its conversation is on, where it's another of yours (none: this
    /// window's own), and its name as its model chip says it (none: here).
    on_key: Option<String>,
    on: Option<String>,
    /// The keyboard to come to its composer as it's next drawn.
    focus_field: bool,
    _composer: Option<Subscription>,
}

impl EventEmitter<SideChatEvent> for SideChatView {}

impl SideChatView {
    /// The side chat `session` beside `main`, or (none) a new one, started by its first message;
    /// on `client`, its conversation's computer's box, sent through `home`, this window's own.
    /// `on` is that computer's key (none: this window's own) and its name as the model chip says it
    /// (none: this one): known before anything's followed, as this window's box may not list the
    /// side chat yet and needs to be told where to ask.
    pub fn new(client: BoxClient, home: BoxClient, live: bool, main: String, session: Option<String>, on: (Option<String>, Option<String>), cx: &mut Context<Self>) -> SideChatView {
        let (on_key, on) = on;
        let composer = cx.new(|cx| {
            let mut composer = Composer::new(client.clone(), Target::New(StartIn::Side(main.clone())), live && session.is_none(), cx);
            composer.set_docked(true, cx);
            composer.set_shown(false, cx);
            composer.set_session_on(on_key.clone(), on.clone(), cx);
            composer
        });
        let subscription = cx.subscribe(&composer, |this: &mut SideChatView, _, event: &ComposerEvent, cx| {
            if let ComposerEvent::Started(start) = event {
                this.open(start.session.clone(), Some(start), cx);
                cx.emit(SideChatEvent::Started(start.session.clone()));
            } else if let ComposerEvent::Plans(asked) = event {
                cx.emit(SideChatEvent::Plans(asked.clone()));
            }
        });
        let mut view = SideChatView { client, home, live, main, shown: Shown::New(composer), on_screen: false, on_key, on, focus_field: false, _composer: Some(subscription) };
        if let Some(session) = session {
            view.open(session, None, cx);
        }
        view
    }

    /// Its computer, as `new` takes it, named again or corrected: what's followed is asked of the
    /// computer it's on.
    pub fn set_on(&mut self, key: Option<String>, on: Option<String>, cx: &mut Context<Self>) {
        if (&self.on_key, &self.on) != (&key, &on) {
            let moved = self.on_key != key;
            self.on_key = key.clone();
            self.on = on.clone();
            if let Shown::New(composer) = &self.shown {
                composer.update(cx, |composer, cx| composer.set_session_on(key.clone(), on.clone(), cx));
            }
            if let Shown::Session(view) = &self.shown {
                let (session, composer) = { let view = view.read(cx); (view.session().to_owned(), view.composer().clone()) };
                let delivery = moved.then(|| kuvo_box::queue::DeliveryBox::new(self.home.clone(), key.clone()));
                composer.update(cx, |composer, cx| {
                    if let Some(delivery) = delivery {
                        composer.set_delivery_box(delivery);
                    }
                    composer.set_session_on(key, on, cx);
                });
                if moved {
                    self.show_session(session, composer, cx);
                }
            }
            cx.notify();
        }
    }

    /// The computer it runs on, by its key, where it's another of yours (none: this one).
    pub fn on_key(&self) -> Option<&str> {
        self.on_key.as_deref()
    }

    /// Hand the first draft and its files to the session's own composer.
    fn open(&mut self, session: String, started: Option<&SessionStart>, cx: &mut Context<Self>) {
        let (client, live) = (self.client.clone(), self.live);
        let started_here = started.is_some();
        let folder = started.and_then(|start| start.folder.clone());
        let composer = cx.new(|cx| {
            let mut composer = Composer::in_folder(client.clone(), Target::Session { id: session.clone(), place: Where::Engine }, folder, live, cx);
            // (Sent through this computer's delivery, as a session's composer's are, to wherever
            // its conversation is.)
            composer.set_delivery_box(kuvo_box::queue::DeliveryBox::new(self.home.clone(), self.on_key.clone()));
            composer.set_session_on(self.on_key.clone(), self.on.clone(), cx);
            composer.set_shown(self.on_screen, cx);
            if let Some(start) = started {
                composer.queue_started(start, cx);
            }
            composer
        });
        // Its model's Sign In, Install and Add Key: as in a session's composer.
        let subscription = cx.subscribe(&composer, |_: &mut SideChatView, _, event: &ComposerEvent, cx| match event {
            ComposerEvent::Accounts(at) => cx.emit(SideChatEvent::Accounts(at.clone())),
            ComposerEvent::Plans(asked) => cx.emit(SideChatEvent::Plans(asked.clone())),
            _ => {}
        });
        self._composer = Some(subscription);
        // (Started by its first message: the keyboard stays with the composer for the next.)
        self.focus_field = self.focus_field || started_here;
        self.show_session(session, composer, cx);
    }

    /// Its session's conversation over `composer`, followed on the computer it's on.
    fn show_session(&mut self, session: String, composer: Entity<Composer>, cx: &mut Context<Self>) {
        let view = cx.new(|cx| ConversationView::new(self.client.clone(), &self.home, self.on_key.as_deref(), session, composer, self.live, cx));
        cx.subscribe(&view, |_, _, open: &crate::conversation::OpenIntegration, cx| {
            cx.emit(SideChatEvent::Integration { id: open.id.clone(), computer: open.computer.clone() });
        }).detach();
        cx.observe(&view, |_, _, cx| cx.notify()).detach();
        view.update(cx, |view, cx| view.set_visible(self.on_screen, cx));
        self.shown = Shown::Session(view);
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
        if let Some(view) = self.conversation() {
            view.update(cx, |view, cx| view.set_visible(on_screen, cx));
        }
        if self.on_screen == on_screen {
            return;
        }
        self.on_screen = on_screen;
        let composer = self.composer(cx);
        if on_screen || self.conversation().is_none() || !self.live {
            composer.update(cx, |composer, cx| composer.set_shown(on_screen, cx));
        }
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
                let queue = view.read(cx).composer().read(cx).delivery_box().queue(&session).unwrap_or_default();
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
                let bar = composer.update(cx, |composer, cx| composer.sign_in_bar(cx)).map(|bar| div().pt(space::S3).child(bar));
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(div().flex_1().min_h_0().child(kuvo_ui::Empty::new("side-chat-intro", "Ask on the Side").then("A chat of its own beside this conversation. It reads the conversation as it is now, and the conversation carries on as it was.").quiet()))
                    .child(div().debug_selector(|| "side-chat-composer".into()).flex_none().px(space::S4).pb(space::S5).child(crate::composer::dock::with_row(composer.clone(), row)).children(bar))
                    .into_any_element()
            }
        };
        div().id("side-chat").debug_selector(|| "side-chat".into()).size_full().child(body)
    }
}
