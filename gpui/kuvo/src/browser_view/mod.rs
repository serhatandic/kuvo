//! The browser in the side panel: a computer's browser, live, through its box's socket
//! ([`kuvo_box::browser_view`], PROTOCOL.md "The browser's live view"). A bar with Back, Forward,
//! Reload and the page's address, then the page's picture, as big as fits and keeping its shape on
//! the panel's surface. Clicks, the wheel and keys go to the page, in its own CSS pixels.
//!
//! The box's keeper owns the browser, its pages, which one's in use and their sizes; this draws what
//! it says and sends what's done. On screen it asks for pictures sized to where it's drawn; hidden it
//! asks for none. A picture is drawn as it comes, and only once it's drawn is
//! the box told, so it sends the next (an older one never drawn is said dropped).
//!
//! It says plainly when its computer's browser isn't running, can't be shown here yet (a Mac's box,
//! or a computer reached over SSH), or its connection ended.

mod element;
mod keys;
mod overview;
mod prompts;
pub mod zoom;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    App, AppContext as _, Bounds, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton as GpuiButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, RenderImage, ScrollEvent,
    SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, point, prelude::FluentBuilder as _, px, size,
};
use kuvo_box::BoxClient;
use kuvo_box::browser_view::{
    BrowserViewConnection, BrowserViewError, Command, Dropped, Frame, Go, Input, Mouse, MouseAction, MouseButton, Page, Pages, PasskeyNotices, ViewMessage,
    Viewport, Wheel,
};
use kuvo_protocol::browser::Selection;
use kuvo_ui::menu::{Menu, MenuEntry, PopoverMenu, Tooltip};
use kuvo_ui::text_field::Paste;
use kuvo_ui::{ActiveTheme, Icon, IconName, IconSize, TextField, TextFieldEvent, TypeSize, theme::{radius, space}};

use element::PageElement;

/// The bar's height, as the panel's tab strip.
pub const BAR_HEIGHT: Pixels = px(40.);

/// A stream that fails again before settling doesn't start an endless series of new sockets.
const REOPEN_SETTLES: Duration = Duration::from_secs(5);
/// A relay may still be in its own backoff when the view tries to reopen. Give brief
/// transport failures two more chances, without retrying a browser that refuses to open.
const REOPEN_DELAYS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(2)];

/// Where a computer's browser stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserState {
    /// Its socket is being opened, or its pages are on their way.
    Connecting,
    /// Its pages are known, and a page is drawn as its pictures come.
    Open,
    /// Its browser isn't running.
    NotRunning,
    /// It can't be shown here yet: a box with no browser of its own (a Mac's), or a computer reached
    /// a way that can't carry its pictures (over SSH).
    Unavailable,
    /// It couldn't be reached: why, in plain words (never its box's own).
    Failed(String),
    /// Its connection ended: why, where that was said.
    Disconnected(Option<String>),
}

/// What the browser tells the panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowserEvent {
    /// Its page's name, whether it's loading, or its state changed: its tab draws again.
    Changed,
    SelectPanelTab(String),
    SelectAgentTab(String),
    /// A local file preview couldn't be opened as a page: show it in the file viewer instead.
    PreviewFailed(String),
}

/// A page's picture, ready to draw.
pub(crate) struct Picture {
    pub target_id: String,
    pub frame_id: u64,
    /// Its own pixels, as its header says them.
    pub width: u32,
    pub height: u32,
    /// The page area in this picture, even while the next zoom's JPEG is on its way.
    css_size: (f64, f64),
    pub image: Arc<RenderImage>,
    /// Made for this view, as large as it was asked for (not another viewer's size, or an agent's).
    ours: bool,
}

/// A picture as it came, decoded off the window's thread: none where its JPEG couldn't be read.
struct Decoded {
    frame: Frame,
    image: Option<Arc<RenderImage>>,
}

/// What the box was last told to show.
#[derive(Clone, Debug, PartialEq)]
enum Told {
    Nothing,
    Viewing { target_id: String, width: u32, height: u32, scale: f32 },
    Stopped,
}

struct ForAsk {
    ask: String,
    target: String,
}

/// The page at `url`, which an agent shows. `seen`: the browser was on screen already.
struct Shows {
    url: String,
    seen: bool,
}

struct PanelBinding {
    group: String,
    id: String,
    // A fresh tab is opened idempotently until acknowledged. Restored tabs just bind to facts.
    needs_creation: bool,
    creating: Option<u64>,
    closing: Option<async_channel::Sender<()>>,
    close_request: Option<u64>,
    close_retried: bool,
}

pub struct BrowserView {
    client: BoxClient,
    live: bool,
    state: BrowserState,
    focus: FocusHandle,
    shown: bool,
    /// Each opening's own number: what an older one opened is closed again.
    opening: u64,
    /// An automatic reopening, or the time its new stream first reported its pages.
    reopened: Option<Instant>,
    connection: Option<BrowserViewConnection>,
    pages: Pages,
    overview: Option<overview::Overview>,
    viewports: HashMap<String, Viewport>,
    /// The page picked from the pages' menu, until the box says it's the one in use.
    picked: Option<String>,
    /// The page a card brought the person to, until that card goes.
    for_ask: Option<ForAsk>,
    /// The page an agent shows, until the pages are known.
    shows: Option<Shows>,
    panel: Option<PanelBinding>,
    agent_page: Option<(String, String)>,
    picture: Option<Picture>,
    /// Pictures replaced since the last frame, for it to take out of the window's atlas.
    pub(crate) retired: Vec<Arc<RenderImage>>,
    /// The picture drawn last, which the box was told of.
    drawn: Option<u64>,
    /// Where the page is drawn, and the display's scale.
    area: Option<Bounds<Pixels>>,
    scale: f32,
    told: Told,
    /// The sizes last asked for, in the display's pixels: a picture of one may still be on its way.
    asked: std::collections::VecDeque<(f32, f32)>,
    /// The telling on its way (its id): the newest goes once it's answered.
    telling: Option<u64>,
    /// The mouse button held down in the page.
    pressed: Option<MouseButton>,
    /// A move on its way, and where the mouse went since; the same for the wheel.
    moving: Option<u64>,
    next_move: Option<(f64, f64, MouseButton)>,
    wheeling: Option<u64>,
    next_wheel: Option<Wheel>,
    /// Where you last sent the page (its id), and its refusal, said under the bar.
    going: Option<u64>,
    /// A zoom asked for, until its box answers.
    zooming: Option<u64>,
    refused: Option<String>,
    /// A New tab search waits for this tab’s own target, not the browser’s active page.
    initial_address: Option<String>,
    /// The local file a fresh preview tab is for, until the box creates it.
    initial_preview: Option<String>,
    address: Entity<TextField>,
    /// What the address field was last set to: other text in it is yours, kept as pages change.
    address_set: String,
    address_disabled: bool,
    editing: bool,
    /// The field wasn't where you typed when it was clicked: the click selects its address whole.
    selects_address: bool,
    /// Where you type goes back to the page on the next frame (after Return or Escape in the field).
    refocus: bool,
    /// Your own password prompts, for any of the pages (the one shown draws its bubble).
    prompts: Vec<prompts::Shown>,
    passkeys: PasskeyNotices,
    _reader: Option<Task<()>>,
    _address: Subscription,
}

impl EventEmitter<BrowserEvent> for BrowserView {}

impl BrowserView {
    /// The browser of `client`'s computer, its socket opened at once. `live`: off the window's thread,
    /// as the app runs; otherwise each request is answered at once (tests and shots, against the
    /// stand-in), and nothing waits on a clock.
    pub fn new(client: BoxClient, live: bool, cx: &mut Context<Self>) -> BrowserView {
        Self::with_panel(client, live, None, None, cx)
    }

    pub(crate) fn for_conversation(
        client: BoxClient,
        live: bool,
        session: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::new(client, live, cx);
        if let Some(overview) = &mut view.overview {
            overview.session = session;
        }
        view
    }

    pub fn new_panel(client: BoxClient, live: bool, group: String, target: Option<String>, cx: &mut Context<Self>) -> BrowserView {
        let needs_creation = target.is_none();
        let id = target.unwrap_or_else(kuvo_box::ids::browser_tab);
        let binding = PanelBinding { group, id, needs_creation, creating: None, closing: None, close_request: None, close_retried: false };
        Self::with_panel(client, live, Some(binding), None, cx)
    }

    pub fn new_agent_page(client: BoxClient, live: bool, group: String, target: String, cx: &mut Context<Self>) -> BrowserView {
        Self::with_panel(client, live, None, Some((group, target)), cx)
    }

    fn with_panel(client: BoxClient, live: bool, panel: Option<PanelBinding>, agent_page: Option<(String, String)>, cx: &mut Context<Self>) -> BrowserView {
        let address = cx.new(|cx| TextField::new(cx).in_frame().placeholder("Search or enter address"));
        let watch = cx.subscribe(&address, |this: &mut BrowserView, _, event: &TextFieldEvent, cx| this.address_said(event, cx));
        cx.on_release(|this: &mut BrowserView, cx| {
            if let Some(connection) = this.connection.take() {
                connection.close();
            }
            for image in this.retired.drain(..).chain(this.picture.take().map(|picture| picture.image)) {
                cx.drop_image(image, None);
            }
        })
        .detach();
        let overview = client
            .advertises(kuvo_box::browser_view::OVERVIEW)
            .then(overview::Overview::default);
        let mut view = BrowserView {
            overview,
            client,
            live,
            state: BrowserState::Connecting,
            focus: cx.focus_handle(),
            shown: true,
            opening: 0,
            reopened: None,
            connection: None,
            pages: Pages::default(),
            viewports: HashMap::new(),
            picked: None,
            for_ask: None,
            shows: None,
            panel,
            agent_page,
            picture: None,
            retired: Vec::new(),
            drawn: None,
            area: None,
            scale: 1.,
            told: Told::Nothing,
            asked: Default::default(),
            telling: None,
            pressed: None,
            moving: None,
            next_move: None,
            wheeling: None,
            next_wheel: None,
            going: None,
            zooming: None,
            refused: None,
            initial_address: None,
            initial_preview: None,
            address,
            address_set: String::new(),
            address_disabled: false,
            editing: false,
            selects_address: false,
            refocus: false,
            prompts: Vec::new(),
            passkeys: PasskeyNotices::default(),
            _reader: None,
            _address: watch,
        };
        view.connect(cx);
        view
    }

    /// Whether it's on screen: on screen it asks for pictures sized to where it's drawn; hidden, for
    /// none. A hidden overview can disconnect without closing the computer’s tabs.
    pub fn set_shown(&mut self, on_screen: bool, cx: &mut Context<Self>) {
        if self.shown != on_screen {
            self.shown = on_screen;
            if self.overview.is_some() {
                if !on_screen {
                    self.opening += 1;
                    self.close();
                } else if self.connection.is_none() {
                    self.connect(cx);
                }
            }
            self.tell_view();
            cx.notify();
        }
    }

    /// Its tab's name: the page's, as the protocol names a tab ("Browser" until a page is known).
    pub fn title(&self) -> SharedString {
        if self.overview.is_some() {
            return kuvo_box::browser_view::overview::TITLE.into();
        }
        self.page().map_or_else(|| "Browser".into(), |page| page.name().into())
    }

    /// Whether the page shown is loading.
    pub fn loading(&self) -> bool {
        self.page().is_some_and(|page| page.loading)
    }

    pub fn state(&self) -> BrowserState {
        self.state.clone()
    }

    /// The browser's pages, as its box last said.
    pub fn pages(&self) -> &Pages {
        &self.pages
    }

    /// One selection for the bar, pictures, input and sharing with the conversation.
    pub fn page(&self) -> Option<&Page> {
        let pages = &self.pages;
        if let Some(tabs) = &self.overview {
            let Selection::Showing(target) = &tabs.selection else { return None };
            return pages.page(target);
        }
        if let Some(panel) = &self.panel {
            return pages.pages.iter().find(|page| page.panel_tab.as_deref() == Some(panel.id.as_str()));
        }
        if let Some((_, target)) = &self.agent_page { return pages.page(target); }
        self.picked.as_deref().and_then(|id| pages.page(id)).or_else(|| pages.active.as_deref().and_then(|id| pages.page(id))).or_else(|| pages.pages.first())
    }

    pub fn panel_id(&self) -> Option<&str> {
        self.panel.as_ref().map(|panel| panel.id.as_str())
    }

    pub fn agent_target(&self) -> Option<&str> {
        self.agent_page.as_ref().map(|(_, target)| target.as_str())
    }

    /// Closing a panel tab is different from dropping its view (app exit).
    /// Keep the view alive until creation and close have been answered.
    pub fn close_tab(&mut self, cx: &mut Context<Self>) {
        self.initial_address = None;
        self.initial_preview = None;
        if let Some(tabs) = &mut self.overview
            && tabs.creating.as_ref().is_some_and(|creating| creating.preview.is_some())
        {
            tabs.creating = None;
        }
        if self.panel.is_none() { return; }
        let (done, wait) = async_channel::bounded(1);
        self.panel.as_mut().unwrap().closing = Some(done);
        let view = cx.entity();
        cx.spawn(async move |_, _| {
            let _ = wait.recv().await;
            drop(view);
        }).detach();
        self.set_shown(false, cx);
        if self.connection.is_none() && self.state != BrowserState::Connecting {
            self.open_socket(None, cx);
        } else {
            self.close_target(cx);
        }
    }

    fn finish_close(&mut self) {
        if let Some(done) = self.panel.as_mut().and_then(|panel| panel.closing.take()) {
            let _ = done.try_send(());
        }
    }

    fn close_target(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(panel) = &mut self.panel else { return true };
        if panel.closing.is_none() || panel.close_request.is_some() { return true; }
        if let Some(connection) = &self.connection {
            match connection.ask(&Command::ClosePanelTab(panel.id.clone())) {
                Ok(id) => panel.close_request = Some(id),
                Err(_) => {
                    self.retry_close(cx);
                    return false;
                }
            }
        }
        true
    }

    fn retry_close(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = &mut self.panel else { return };
        if !panel.close_retried {
            panel.close_retried = true;
            panel.close_request = None;
            self.open_socket(None, cx);
        } else {
            self.finish_close();
            self.close();
        }
    }

    /// The picture drawn last (its frame's id).
    pub fn drawn_frame(&self) -> Option<u64> {
        self.drawn
    }

    /// The pixels the page element paints, for browser scenarios.
    #[cfg(feature = "stand-in")]
    pub fn page_pixels(&self) -> Option<&[u8]> {
        self.shown_picture()?.image.as_bytes(0)
    }

    /// The address field.
    pub fn address(&self) -> &Entity<TextField> {
        &self.address
    }

    // MARK: Its socket

    /// Connects where it couldn't (its computer is back: woken).
    pub(crate) fn retry_unconnected(&mut self, cx: &mut Context<Self>) {
        if (self.shown || self.overview.is_none()) && !matches!(self.state, BrowserState::Connecting | BrowserState::Open) {
            self.try_again(cx);
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        self.reopened = None;
        self.open_socket(None, cx);
    }

    fn open_socket(&mut self, fallback: Option<BrowserState>, cx: &mut Context<Self>) {
        self.close();
        self.state = BrowserState::Connecting;
        self.opening += 1;
        let opening = self.opening;
        let client = self.client.clone();
        if self.live {
            cx.spawn(async move |this, cx| {
                let executor = cx.background_executor().clone();
                let started = executor.now();
                let mut delays = REOPEN_DELAYS.into_iter();
                let opened = loop {
                    let client = client.clone();
                    let attempt = executor.spawn(async move { client.open_browser_view() }).await;
                    if fallback.is_none() || !matches!(&attempt, Err(BrowserViewError::Failed(_))) {
                        break attempt;
                    }
                    let Some(delay) = delays.next().filter(|delay| executor.now().duration_since(started).saturating_add(*delay) <= REOPEN_SETTLES) else {
                        break attempt;
                    };
                    executor.timer(delay).await;
                    if !this.update(cx, |this, _| this.opening == opening).unwrap_or(false) {
                        return;
                    }
                };
                let socket = opened.as_ref().ok().cloned();
                if this.update(cx, |this, cx| this.opened(opening, opened, fallback, cx)).is_err()
                    && let Some(socket) = socket
                {
                    // The tab (or the conversation's computer) changed while it opened.
                    socket.close();
                }
            }).detach();
        } else {
            self.opened(opening, client.open_browser_view(), fallback, cx);
        }
    }

    fn opened(&mut self, opening: u64, opened: Result<BrowserViewConnection, BrowserViewError>, fallback: Option<BrowserState>, cx: &mut Context<Self>) {
        if opening != self.opening {
            if let Ok(connection) = opened {
                connection.close();
            }
            return;
        }
        let mut failed_preview = None;
        match opened {
            Ok(connection) => {
                self.connection = Some(connection.clone());
                // Only creation is idempotent. Never retry a navigation or input. A preview
                // creation retries as a preview, never as a normal tab.
                let resend_preview = if let Some(tabs) = &mut self.overview
                    && let Some(creating) = &mut tabs.creating
                {
                    let command = match &creating.preview {
                        Some(path) => Command::NewPreviewTab { panel: String::new(), tab: creating.tab.clone(), path: path.clone() },
                        None => Command::NewPanelTab { panel: String::new(), tab: creating.tab.clone() },
                    };
                    match connection.ask(&command) {
                        Ok(id) => {
                            creating.request = id;
                            None
                        }
                        Err(_) => creating.preview.clone(),
                    }
                } else {
                    None
                };
                if let Some(path) = resend_preview {
                    if let Some(tabs) = &mut self.overview {
                        tabs.creating = None;
                    }
                    failed_preview = Some(path);
                }
                if let Some(panel) = &mut self.panel {
                    if panel.needs_creation && panel.closing.is_none() {
                        match connection.ask(&Command::NewPanelTab { panel: panel.group.clone(), tab: panel.id.clone() }) {
                            Ok(id) => panel.creating = Some(id),
                            Err(_) => {
                                self.state = BrowserState::Failed(self.cant_be_shown());
                                self.finish_close();
                                return;
                            }
                        }
                    }
                }
                if !self.close_target(cx) { return; }
                self.read(connection, cx);
            }
            Err(error) => {
                self.state = fallback.unwrap_or_else(|| match error {
                    BrowserViewError::NoBrowser(_) | BrowserViewError::NotThisWay(_) => BrowserState::Unavailable,
                    BrowserViewError::NotRunning(_) => BrowserState::NotRunning,
                    BrowserViewError::Refused(_) => BrowserState::Failed(self.cant_be_shown()),
                    BrowserViewError::Failed(why) => BrowserState::Failed(why),
                });
                let from_creating = self.overview.as_mut().and_then(|tabs| {
                    if tabs.creating.as_ref().is_some_and(|creating| creating.preview.is_some()) {
                        tabs.creating.take().and_then(|creating| creating.preview)
                    } else {
                        None
                    }
                });
                failed_preview = self.initial_preview.take().or(from_creating);
            }
        }
        if let Some(path) = failed_preview {
            cx.emit(BrowserEvent::PreviewFailed(path));
        }
        if self.connection.is_none() { self.finish_close(); }
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    /// Why its browser couldn't be had when its box turned the socket down, said plainly with its
    /// computer's name as you gave it: its box's words (a route's, like "Open this route as a
    /// WebSocket.") are for its box, not for you.
    fn cant_be_shown(&self) -> String {
        let name = self.client.describe();
        if self.client.here() || name.trim().is_empty() {
            return "This computer’s browser can’t be shown here right now.".into();
        }
        format!("{name}’s browser can’t be shown here right now.")
    }

    /// Reads what the box says as it comes, all that's come by then at a time: of its pictures only
    /// the newest is decoded (off the window's thread) and drawn; those it replaced are said dropped.
    fn read(&mut self, connection: BrowserViewConnection, cx: &mut Context<Self>) {
        let opening = self.opening;
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(mut batch) = connection.next().await {
                while let Some(more) = connection.try_next() {
                    batch.extend(more);
                }
                // Finish the batch (including any error it reports) before closing.
                let ended = if matches!(batch.last(), Some(ViewMessage::Ended(_))) { batch.pop() } else { None };
                // Release the coalesced move and wheel as soon as their replies
                // arrive, even when the same batch includes a large JPEG.
                let Ok(newest) = this.update(cx, |this, cx| {
                    if this.opening != opening || batch.is_empty() { return None; }
                    this.take(batch, cx)
                }) else {
                    return;
                };
                if let Some((frame, css_size)) = newest {
                    let decoded = cx.background_executor().spawn(async move { decode(frame) }).await;
                    if this.update(cx, |this, cx| {
                        if this.opening == opening {
                            this.took_picture(decoded, css_size);
                            cx.notify();
                        }
                    }).is_err() {
                        return;
                    }
                }
                if let Some(ViewMessage::Ended(why)) = ended {
                    let _ = this.update(cx, |this, cx| {
                        if this.opening == opening {
                            this.ended(why, cx);
                        }
                    });
                    return;
                }
            }
            // A transport may end its message channel without a final Ended message.
            let _ = this.update(cx, |this, cx| {
                if this.opening == opening {
                    this.ended(None, cx);
                }
            });
        }));
    }

    fn take(&mut self, said: Vec<ViewMessage>, cx: &mut Context<Self>) -> Option<(Frame, (f64, f64))> {
        let mut newest = None;
        let mut only_frames = true;
        let before = (self.title(), self.loading(), self.state.clone());
        let mut preview_failed = None;
        for message in said {
            only_frames &= matches!(message, ViewMessage::Frame(_));
            match message {
                ViewMessage::Frame(frame) => {
                    // A later viewport can be in this same batch. Pair the picture with
                    // its own CSS dimensions before handling any more messages.
                    let css_size = self.css_size(&frame);
                    if let Some((older, _)) = newest.replace((frame, css_size)) {
                        self.dropped(older.frame_id, Dropped::Backpressure);
                    }
                }
                ViewMessage::Pages(pages) => self.took_pages(pages, cx),
                ViewMessage::Viewport(viewport) => {
                    self.viewports.insert(viewport.target_id.clone(), viewport);
                }
                ViewMessage::Answer { id, refused } => {
                    if self.panel.as_ref().is_some_and(|panel| panel.close_request == Some(id)) {
                        if refused.is_some() {
                            self.retry_close(cx);
                        } else {
                            self.finish_close();
                            self.close();
                        }
                        return None;
                    }
                    if let Some(panel) = &mut self.panel && panel.creating == Some(id) {
                        panel.creating = None;
                        panel.needs_creation = refused.is_some();
                        if refused.is_some() {
                            self.state = BrowserState::Failed(self.cant_be_shown());
                            if self.panel.as_ref().is_some_and(|panel| panel.closing.is_none()) {
                                self.finish_close();
                            }
                        }
                    }
                    if let Some(tabs) = &mut self.overview {
                        if tabs.waiting.as_ref().is_some_and(|(asked, _, _)| *asked == id) {
                            let (_, target, url) = tabs.waiting.take().unwrap();
                            tabs.previews.insert(target, (url, None));
                        }
                        if tabs.creating.as_ref().is_some_and(|creating| creating.request == id) && refused.is_some() {
                            let creating = tabs.creating.take().expect("a creating tab");
                            if let Some(path) = creating.preview {
                                preview_failed = Some(path);
                            } else {
                                self.initial_address = None;
                                self.initial_preview = None;
                                self.refused = refused.clone();
                            }
                        }
                    }
                    self.prompt_answered(id, refused.clone());
                    self.answered(id, refused);
                }
                ViewMessage::Prompt(prompt) => self.took_prompt(prompt),
                ViewMessage::PromptClosed { target_id, id } => self.prompt_closed(&target_id, &id),
                ViewMessage::PanelTabs(_) => {}
                ViewMessage::Other { method, params } if method == "Kuvo.error" => {
                    if let Some(message) = params.get("message").and_then(|message| message.as_str()).filter(|message| !message.trim().is_empty()) {
                        self.state = BrowserState::Failed(message.to_owned());
                    }
                }
                ViewMessage::Other { method, params } if method == "Kuvo.preview" => self.preview(&params),
                ViewMessage::Other { method, params } => {
                    let gone = |asked: &ForAsk| match method.as_str() {
                        "Kuvo.askClosed" => params["id"] == asked.ask.as_str(),
                        // (Read again after a while away.)
                        "Kuvo.hello" => params["asks"].as_array().is_some_and(|asks| asks.iter().all(|each| each["id"] != asked.ask.as_str())),
                        _ => false,
                    };
                    self.for_ask.take_if(|asked| gone(asked));
                    self.passkeys.receive(&method, &params);
                }
                ViewMessage::Ended(_) | ViewMessage::External { .. } => {}
            }
        }
        if only_frames { return newest; }
        self.send_initial_address(cx);
        self.show_named(cx);
        if let Some(path) = preview_failed {
            cx.emit(BrowserEvent::PreviewFailed(path));
        }
        self.tell_view();
        self.request_preview();
        self.send_move();
        self.send_wheel();
        self.show_address(cx);
        if (self.title(), self.loading(), self.state.clone()) != before {
            cx.emit(BrowserEvent::Changed);
        }
        cx.notify();
        newest
    }

    fn took_pages(&mut self, pages: Pages, cx: &Context<Self>) {
        self.passkeys.retain_pages(&pages);
        if let Some(tabs) = &mut self.overview {
            tabs.previews.retain(|target, (url, _)| {
                pages.page(target).is_some_and(|page| page.url == *url && !page.loading)
            });
            if let Some(creating) = &tabs.creating
                && let Some(page) = pages.pages.iter().find(|p| p.panel_tab.as_ref() == Some(&creating.tab))
            {
                self.picked = Some(page.target_id.clone());
                tabs.selection = Selection::Showing(page.target_id.clone());
                tabs.creating = None;
            } else {
                let follow = self.picked.is_none() && self.state == BrowserState::Open;
                tabs.selection.update(&self.pages, &pages, tabs.session.as_deref(), follow);
            }
        }
        self.pages = pages;
        if self.picked.as_deref().is_some_and(|picked| (self.panel.is_none() && self.pages.active.as_deref() == Some(picked)) || self.pages.page(picked).is_none()) {
            self.picked = None;
        }
        self.keep_to_ask();
        if self.state == BrowserState::Connecting && self.connection.is_some() {
            self.state = BrowserState::Open;
            if self.reopened.is_some() {
                self.reopened = Some(cx.background_executor().now());
            }
        }
        self.viewports.retain(|target, _| self.pages.page(target).is_some());
        self.forget_other_pages_picture();
    }

    fn took_picture(&mut self, decoded: Decoded, css_size: (f64, f64)) {
        let Decoded { frame, image } = decoded;
        let showing = self.page().map(|page| page.target_id.as_str()) == Some(frame.target_id.as_str());
        let (true, true, Some(image)) = (self.shown, showing, image) else {
            self.dropped(frame.frame_id, Dropped::Unsent);
            return;
        };
        let ours = self.asked.iter().any(|(width, height)| (width - frame.width as f32).abs() <= NEAR && (height - frame.height as f32).abs() <= NEAR);
        let picture = Picture { target_id: frame.target_id, frame_id: frame.frame_id, width: frame.width, height: frame.height, css_size, image, ours };
        if let Some(older) = self.picture.replace(picture) {
            self.retire(older, Dropped::Backpressure);
        }
    }

    /// A picture no longer drawn: out of the atlas, and said dropped where it never was drawn.
    fn retire(&mut self, picture: Picture, reason: Dropped) {
        if self.drawn != Some(picture.frame_id) {
            self.dropped(picture.frame_id, reason);
        }
        self.retired.push(picture.image);
    }

    fn forget_other_pages_picture(&mut self) {
        let showing = self.page().map(|page| page.target_id.clone());
        if self.picture.as_ref().is_some_and(|picture| Some(&picture.target_id) != showing.as_ref())
            && let Some(picture) = self.picture.take()
        {
            self.pressed = None;
            self.next_move = None;
            self.next_wheel = None;
            self.retire(picture, Dropped::Unsent);
        }
    }

    fn dropped(&self, frame_id: u64, reason: Dropped) {
        if let Some(connection) = &self.connection {
            let _ = connection.send(&Command::FrameDropped { frame_id, reason });
        }
    }

    fn answered(&mut self, id: u64, refused: Option<String>) {
        if self.telling == Some(id) {
            self.telling = None;
        }
        if self.moving == Some(id) {
            self.moving = None;
        }
        if self.wheeling == Some(id) {
            self.wheeling = None;
        }
        if self.going == Some(id) {
            self.going = None;
            self.refused = refused;
        } else if self.zooming == Some(id) {
            self.zooming = None;
            self.refused = refused;
        }
    }

    /// Its socket ended: the browser stopped, or the connection went.
    fn ended(&mut self, why: Option<String>, cx: &mut Context<Self>) {
        if let Some(panel) = &mut self.panel {
            if panel.closing.is_some() {
                self.retry_close(cx);
                return;
            }
            if panel.close_request.is_some() { return; }
        }
        // A failure its box already said (Kuvo.error) stays said once the socket closes.
        if matches!(self.state, BrowserState::Failed(_)) {
            self.close();
            return;
        }
        let lost = BrowserState::Disconnected(why.filter(|why| !why.trim().is_empty()));
        let now = cx.background_executor().now();
        if self.state == BrowserState::Open && self.reopened.is_none_or(|at| now.duration_since(at) >= REOPEN_SETTLES) {
            self.reopened = Some(now);
            // Request a fresh view; never replay input or navigation whose outcome is unknown.
            self.open_socket(Some(lost), cx);
        } else {
            self.close();
            self.state = lost;
        }
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    /// Closes its socket, and forgets what was on its way.
    fn close(&mut self) {
        if let Some(connection) = self.connection.take() {
            connection.close();
        }
        self._reader = None;
        self.reset();
    }

    fn reset(&mut self) {
        if let Some(tabs) = &mut self.overview {
            tabs.waiting = None;
            tabs.previews.clear();
            self.picked = None;
        }
        self.told = Told::Nothing;
        self.telling = None;
        self.moving = None;
        self.next_move = None;
        self.wheeling = None;
        self.next_wheel = None;
        self.going = None;
        self.zooming = None;
        self.pressed = None;
        self.drawn = None;
        // (Prompts belong to the connection: a new one is offered its own.)
        self.prompts.clear();
        self.passkeys = PasskeyNotices::default();
        self.viewports.clear();
        if let Some(picture) = self.picture.take() {
            self.retired.push(picture.image);
        }
    }

    // MARK: What the box is asked to show

    /// Laid out at `bounds` (from its element, as it's drawn), on a display of `scale`: the box is
    /// asked for pictures that size.
    pub(crate) fn laid_out(&mut self, bounds: Bounds<Pixels>, scale: f32, _cx: &mut Context<Self>) {
        if self.area != Some(bounds) || self.scale != scale {
            self.area = Some(bounds);
            self.scale = scale;
            self.tell_view();
        }
    }

    /// Tells the box what to show: the page shown, sized to where it's drawn, while it's on screen;
    /// nothing while it's hidden. One telling at a time, then the newest if it changed meanwhile.
    fn tell_view(&mut self) {
        let Some(connection) = self.connection.clone() else { return };
        if self.telling.is_some() {
            return;
        }
        let wanted = match (self.shown && self.state == BrowserState::Open, self.page(), self.area) {
            (true, Some(page), Some(area)) => Told::Viewing {
                target_id: page.target_id.clone(),
                // (Never less than its place: what's over is cut off, not stretched to fill it.)
                width: f32::from(area.size.width).ceil().max(1.) as u32,
                height: f32::from(area.size.height).ceil().max(1.) as u32,
                scale: self.scale,
            },
            _ if self.told == Told::Nothing => return,
            _ => Told::Stopped,
        };
        if wanted == self.told {
            return;
        }
        let command = match &wanted {
            Told::Viewing { target_id, width, height, scale } => match &self.overview {
                Some(overview) => Command::PanelView {
                    target_id: target_id.clone(),
                    width: *width,
                    height: *height,
                    scale: *scale,
                    follow: self.picked.is_none(),
                    session: overview.session.clone(),
                },
                None => Command::View { target_id: target_id.clone(), width: *width, height: *height, scale: *scale },
            },
            _ => Command::StopView,
        };
        if let Ok(id) = connection.ask(&command) {
            self.telling = Some(id);
            if let Told::Viewing { width, height, scale, .. } = &wanted {
                self.asked.truncate(3);
                self.asked.push_front((*width as f32 * scale, *height as f32 * scale));
            }
            self.told = wanted;
        }
    }

    /// The picture to draw: the page shown's, while it's open and on screen.
    pub(crate) fn shown_picture(&self) -> Option<&Picture> {
        let picture = self.picture.as_ref()?;
        let showing = self.page()?.target_id == picture.target_id;
        (self.shown && showing && self.state == BrowserState::Open).then_some(picture)
    }

    /// Where `picture` is drawn in `area`. One made for this view keeps its own pixels, each on one of
    /// the display's, so its text stays sharp: also while its place changes and the next is on its
    /// way. Any other is as big as fits.
    pub(crate) fn placed(&self, picture: &Picture, area: Bounds<Pixels>) -> Bounds<Pixels> {
        let held = self.page().is_some_and(|page| page.working);
        let fills = [(area.size.width, picture.width), (area.size.height, picture.height)].iter().all(|(room, came)| (f32::from(*room) * self.scale - *came as f32).abs() <= NEAR + self.scale);
        if fills || picture.ours && !held {
            sharp(area, picture.width, picture.height, self.scale)
        } else {
            fitted(area, picture.width, picture.height)
        }
    }

    /// Its picture was drawn: the box is told, once, so it sends the next.
    pub(crate) fn drawn(&mut self, frame_id: u64) {
        if self.drawn == Some(frame_id) {
            return;
        }
        self.drawn = Some(frame_id);
        if let Some(connection) = &self.connection {
            let _ = connection.send(&Command::FrameAck(frame_id));
        }
    }

    // MARK: Where the page goes

    /// The New tab field submits before Chrome has necessarily created the tab.
    /// Send its input once this view has its own target; the box resolves addresses and searches.
    pub fn open_address(&mut self, input: String, cx: &mut Context<Self>) {
        self.for_ask = None;
        if let Some(tabs) = &mut self.overview {
            tabs.selection = Selection::Overview;
        }
        self.initial_preview = None;
        self.initial_address = Some(input);
        self.send_initial_address(cx);
    }

    /// Opens a local HTML file in a fresh isolated browser context: the box's preview tab loads
    /// the file itself, so there is no separate navigation command.
    pub fn open_preview(&mut self, path: String, cx: &mut Context<Self>) {
        if self.overview.is_none()
            || !matches!(self.state, BrowserState::Connecting | BrowserState::Open)
        {
            cx.emit(BrowserEvent::PreviewFailed(path));
            return;
        }
        self.for_ask = None;
        if let Some(tabs) = &mut self.overview {
            tabs.selection = Selection::Overview;
        }
        self.initial_address = None;
        self.initial_preview = Some(path);
        self.send_initial_address(cx);
    }

    fn send_initial_address(&mut self, cx: &mut Context<Self>) {
        if let Some(path) = self.initial_preview.clone() {
            if self.state == BrowserState::Connecting {
                return;
            }
            if self.state != BrowserState::Open || self.overview.is_none() {
                self.initial_preview = None;
                cx.emit(BrowserEvent::PreviewFailed(path));
                return;
            }
            if self.overview.as_ref().is_some_and(|tabs| tabs.creating.is_some()) {
                return;
            }
            self.initial_preview = None;
            let tab = kuvo_box::ids::browser_tab();
            let requested = self.connection.as_ref().map(|connection| {
                connection.ask(&Command::NewPreviewTab { panel: String::new(), tab: tab.clone(), path: path.clone() })
            });
            match requested {
                Some(Ok(id)) => {
                    if let Some(tabs) = &mut self.overview {
                        tabs.creating = Some(overview::Creating { request: id, tab, preview: Some(path) });
                    }
                    return;
                }
                _ => {
                    cx.emit(BrowserEvent::PreviewFailed(path));
                    return;
                }
            }
        }
        if self.initial_address.is_some()
            && self.state == BrowserState::Open
            && let Some(tabs) = &mut self.overview
        {
            if tabs.creating.is_some() {
                return;
            }
            if tabs.selection == Selection::Overview {
                self.create_tab();
                return;
            }
        }
        if self.state != BrowserState::Open || self.page().is_none() || self.connection.is_none()
            || self.panel.as_ref().is_some_and(|panel| panel.closing.is_some()) {
            return;
        }
        if let Some(input) = self.initial_address.clone()
            && self.try_go(Go::Address(input), cx)
        {
            self.initial_address = None;
        }
    }

    fn go(&mut self, go: Go, cx: &mut Context<Self>) {
        self.try_go(go, cx);
    }

    fn try_go(&mut self, go: Go, cx: &mut Context<Self>) -> bool {
        let (Some(connection), Some(target_id)) = (self.connection.clone(), self.page().map(|page| page.target_id.clone())) else { return false };
        self.refused = None;
        let sent = if let Ok(id) = connection.ask(&Command::Go { target_id, go }) {
            self.going = Some(id);
            true
        } else {
            false
        };
        cx.notify();
        sent
    }

    /// Shows the page the card `ask` is about, whatever page agents use meanwhile, until that card
    /// goes or the person picks another.
    pub fn show_for_ask(&mut self, target: &str, ask: &str, cx: &mut Context<Self>) {
        self.for_ask = Some(ForAsk { ask: ask.to_owned(), target: target.to_owned() });
        self.keep_to_ask();
        self.forget_other_pages_picture();
        self.editing = false;
        self.tell_view();
        self.show_address(cx);
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    /// Shows the open page at `url`, where it's one the conversation has: what's shown here is shared
    /// with it, so an agent's word alone never brings up a page of the person's or of another
    /// conversation. (Nor does it make this browser go anywhere: one that isn't open isn't opened.)
    /// `made`: this browser was made for it.
    pub fn show_open_page(&mut self, url: &str, made: bool, cx: &mut Context<Self>) {
        self.shows = Some(Shows { url: url.to_owned(), seen: self.shown && !made });
        self.show_named(cx);
    }

    fn show_named(&mut self, cx: &mut Context<Self>) {
        if self.state != BrowserState::Open || self.connection.is_none() { return; }
        let Some(Shows { url, seen }) = self.shows.take() else { return };
        let session = self.overview.as_ref().and_then(|tabs| tabs.session.as_deref());
        let here = self.page().filter(|_| seen).map(|page| page.target_id.as_str());
        let its = |page: &&Page| {
            page.url.trim_end_matches('/') == url.trim_end_matches('/')
                && (session.is_some() && page.session.as_deref() == session || here == Some(page.target_id.as_str()))
        };
        if let Some(target) = self.pages.pages.iter().find(its).map(|page| page.target_id.clone()) {
            self.pick(target, cx);
        } else if !seen && self.for_ask.is_none() && let Some(tabs) = &mut self.overview {
            // Opened for it alone: the person picks what else to show.
            tabs.selection = Selection::Overview;
            self.picked = None;
        }
    }

    fn keep_to_ask(&mut self) {
        let Some(asked) = self.for_ask.as_ref().filter(|asked| self.pages.page(&asked.target).is_some()) else { return };
        self.picked = Some(asked.target.clone());
        if let Some(tabs) = &mut self.overview {
            tabs.selection = Selection::Showing(asked.target.clone());
        }
    }

    /// Shows a page picked from the pages' menu: the box makes it the one in use.
    fn pick(&mut self, target_id: String, cx: &mut Context<Self>) {
        self.for_ask = None;
        if self.page().map(|page| page.target_id.as_str()) == Some(target_id.as_str()) {
            return;
        }
        if self.panel.is_some() || self.agent_page.is_some() {
            if let Some(page) = self.pages.page(&target_id) {
                match &page.panel_tab {
                    Some(id) => cx.emit(BrowserEvent::SelectPanelTab(id.clone())),
                    None => cx.emit(BrowserEvent::SelectAgentTab(target_id)),
                }
            }
            return;
        }
        if let Some(tabs) = &mut self.overview {
            tabs.selection = Selection::Showing(target_id.clone());
        }
        self.picked = (self.pages.active.as_ref() != Some(&target_id)).then_some(target_id);
        self.forget_other_pages_picture();
        self.editing = false;
        self.tell_view();
        self.show_address(cx);
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    fn address_said(&mut self, event: &TextFieldEvent, cx: &mut Context<Self>) {
        match event {
            TextFieldEvent::Changed => self.editing = self.address.read(cx).text() != self.address_set,
            TextFieldEvent::Submit(text) => {
                let typed = text.trim();
                if !typed.is_empty() && self.showing_tabs() {
                    self.editing = false;
                    self.open_address(typed.to_owned(), cx);
                    return;
                }
                let Some(page) = self.page() else { return };
                if typed.is_empty() {
                    return;
                }
                // The address as it's shown goes as the page has it (`http:` and all).
                let input = if typed == shown_address(&page.url) { page.url.clone() } else { typed.to_owned() };
                self.go(Go::Address(input), cx);
                self.editing = false;
                self.refocus = true;
            }
            TextFieldEvent::Cancel => {
                self.editing = false;
                self.show_address(cx);
                self.refocus = true;
                cx.notify();
            }
        }
    }

    /// The page's address in its field, unless you're writing there; the field takes nothing while
    /// there's no page to send it to.
    fn show_address(&mut self, cx: &mut Context<Self>) {
        let page = self.page();
        let disabled = page.is_none() && !self.showing_tabs();
        let shown = page.map(|page| page.url.as_str()).or_else(|| self.lost_address()).map(shown_address).unwrap_or_default();
        if !self.editing && self.address.read(cx).text() != shown {
            self.address_set = shown.clone();
            self.address.update(cx, |field, cx| field.set_text(shown, cx));
        }
        if self.address_disabled != disabled {
            self.address_disabled = disabled;
            self.address.update(cx, |field, cx| field.set_disabled(disabled, cx));
        }
    }

    // MARK: The mouse and the keys

    /// Where `position` is in the page, in its CSS pixels: none outside its picture (unless
    /// `clamped`, to its nearest edge, for a drag that left it).
    fn page_point(&self, position: Point<Pixels>, clamped: bool) -> Option<(f64, f64)> {
        let picture = self.shown_picture()?;
        if !clamped && !self.area?.contains(&position) {
            return None;
        }
        let rect = self.placed(picture, self.area?);
        let (width, height) = (f32::from(rect.size.width), f32::from(rect.size.height));
        if width <= 0. || height <= 0. {
            return None;
        }
        let mut across = f32::from(position.x - rect.origin.x) / width;
        let mut down = f32::from(position.y - rect.origin.y) / height;
        if clamped {
            across = across.clamp(0., 1.);
            down = down.clamp(0., 1.);
        } else if !(0.0..=1.0).contains(&across) || !(0.0..=1.0).contains(&down) {
            return None;
        }
        let (css_width, css_height) = picture.css_size;
        Some((hundredths(across as f64 * css_width), hundredths(down as f64 * css_height)))
    }

    /// The page's CSS viewport, which its pictures show whole: as its box last said, else the size
    /// asked for where the picture has its shape, else the browser's usual width.
    fn css_size(&self, picture: &Frame) -> (f64, f64) {
        if let Some(viewport) = self.viewports.get(&picture.target_id).filter(|viewport| viewport.width > 0. && viewport.height > 0.) {
            return (viewport.width, viewport.height);
        }
        let shape = picture.width.max(1) as f64 / picture.height.max(1) as f64;
        if let Told::Viewing { width, height, .. } = &self.told
            && ((*width as f64 / (*height).max(1) as f64) - shape).abs() < 0.02
        {
            return (*width as f64, *height as f64);
        }
        (1280., (1280. / shape).round())
    }

    fn send_input(&self, input: Input) {
        if let (Some(connection), Some(page)) = (&self.connection, self.page()) {
            let _ = connection.send(&Command::Input { target_id: page.target_id.clone(), input });
        }
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(button) = button(event.button) else { return };
        let Some((x, y)) = self.page_point(event.position, false) else { return };
        self.next_move = None;
        self.pressed = Some(button);
        self.send_input(Input::Mouse(Mouse { action: MouseAction::Pressed, x, y, button, click_count: event.click_count as u32, modifiers: modifiers(event.modifiers) }));
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        if self.pressed != button(event.button) {
            return;
        }
        let Some(button) = self.pressed.take() else { return };
        let Some((x, y)) = self.page_point(event.position, true) else { return };
        self.next_move = None;
        self.send_input(Input::Mouse(Mouse { action: MouseAction::Released, x, y, button, click_count: event.click_count as u32, modifiers: modifiers(event.modifiers) }));
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent) {
        let Some((x, y)) = self.page_point(event.position, self.pressed.is_some()) else { return };
        self.next_move = Some((x, y, self.pressed.unwrap_or(MouseButton::None)));
        self.send_move();
    }

    /// The mouse's newest place, one move on its way at a time.
    fn send_move(&mut self) {
        if self.moving.is_some() {
            return;
        }
        let (Some(connection), Some(page), Some((x, y, button))) = (self.connection.clone(), self.page().map(|page| page.target_id.clone()), self.next_move.take()) else { return };
        let mouse = Mouse { action: MouseAction::Moved, x, y, button, click_count: 0, modifiers: Default::default() };
        self.moving = connection.ask(&Command::Input { target_id: page, input: Input::Mouse(mouse) }).ok();
    }

    fn scroll(&mut self, event: &ScrollEvent) {
        let Some((x, y)) = self.page_point(event.position, false) else { return };
        let (Some(picture), Some(area)) = (self.shown_picture(), self.area) else { return };
        // Moved as far in the page as on screen.
        let rect = self.placed(picture, area);
        let ratio = picture.css_size.0 / f32::from(rect.size.width).max(1.) as f64;
        let delta = event.delta.pixel_delta(px(40.));
        let (delta_x, delta_y) = (-f32::from(delta.x) as f64 * ratio, -f32::from(delta.y) as f64 * ratio);
        let wheel = match self.next_wheel.take() {
            Some(before) => Wheel { x, y, delta_x: before.delta_x + delta_x, delta_y: before.delta_y + delta_y, modifiers: modifiers(event.modifiers) },
            None => Wheel { x, y, delta_x, delta_y, modifiers: modifiers(event.modifiers) },
        };
        self.next_wheel = Some(wheel);
        self.send_wheel();
    }

    /// The wheel's turn since, one on its way at a time.
    fn send_wheel(&mut self) {
        if self.wheeling.is_some() {
            return;
        }
        let (Some(connection), Some(page), Some(wheel)) = (self.connection.clone(), self.page().map(|page| page.target_id.clone()), self.next_wheel.take()) else { return };
        let wheel = Wheel { delta_x: hundredths(wheel.delta_x), delta_y: hundredths(wheel.delta_y), ..wheel };
        self.wheeling = connection.ask(&Command::Input { target_id: page, input: Input::Wheel(wheel) }).ok();
    }

    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.state != BrowserState::Open || self.page().is_none() {
            return;
        }
        let keystroke = &event.keystroke;
        let m = keystroke.modifiers;
        if m.platform && keystroke.key == "v" && !m.shift && !m.alt && !m.control {
            cx.stop_propagation();
            self.paste(cx);
            return;
        }
        let Some(keys) = keys::sent(keystroke) else { return };
        cx.stop_propagation();
        for key in keys {
            self.send_input(Input::Key(key));
        }
    }

    /// Puts this Mac's clipboard's text where the page is typed into (Chrome's own clipboard is on
    /// its computer).
    fn paste(&mut self, cx: &mut Context<Self>) {
        let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()).filter(|text| !text.is_empty()) else { return };
        self.send_input(Input::Text(text));
    }

    // MARK: Drawn

    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.connect(cx);
        cx.emit(BrowserEvent::Changed);
        cx.notify();
    }

    fn nav_button(&self, id: &'static str, icon: IconName, tip: &'static str, enabled: bool, go: Go, cx: &mut Context<Self>) -> impl IntoElement {
        let c = cx.theme().colors.clone();
        div()
            .id(id)
            .debug_selector(move || id.into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(26.))
            .rounded(radius::NAV)
            .tooltip(move |_, cx| Tooltip::new(tip).build(cx))
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(c.hover)).on_click(cx.listener(move |this, _, _, cx| this.go(go.clone(), cx))))
            .child(Icon::new(icon).size(IconSize::XSmall).color(if enabled { c.icon } else { c.text_faint }))
    }

    fn bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let c = theme.colors.clone();
        let page = self.page();
        let (back, forward, loading) = page.map_or((false, false, false), |page| (page.can_go_back, page.can_go_forward, page.loading));
        let has_page = page.is_some();
        div()
            .debug_selector(|| "browser-bar".into())
            .flex()
            .flex_none()
            .items_center()
            .gap(space::S1)
            .h(BAR_HEIGHT)
            .px(space::S2)
            .border_b_1()
            .border_color(c.border)
            .when(self.overview.is_some() && !self.showing_tabs(),|bar|bar.child(self.overview_button(cx)))
            .when(!self.showing_tabs(),|bar|bar
            .child(self.nav_button("browser-back", IconName::ArrowLeft, "Back", back, Go::Back, cx))
            .child(self.nav_button("browser-forward", IconName::ArrowRight, "Forward", forward, Go::Forward, cx))
            .child(if loading {
                self.nav_button("browser-stop", IconName::Close, "Stop", true, Go::Stop, cx).into_any_element()
            } else {
                self.nav_button("browser-reload", IconName::Refresh, "Reload", has_page, Go::Reload, cx).into_any_element()
            }))
            .child(
                div()
                    .id("browser-address-box")
                    .flex_1()
                    .min_w_0()
                    .capture_any_mouse_down(cx.listener(|this, _, window, cx| this.selects_address = !this.address.focus_handle(cx).is_focused(window)))
                    .on_mouse_down(GpuiButton::Left, cx.listener(|this, _, window, cx| {
                        let field = this.address.focus_handle(cx);
                        if !field.is_focused(window) {
                            window.focus(&field, cx);
                        }
                    }))
                    // A first click takes the whole address, as a browser's does.
                    .on_mouse_up(GpuiButton::Left, cx.listener(|this, _, _, cx| {
                        if std::mem::take(&mut this.selects_address) {
                            this.address.update(cx, |field, cx| {
                                let all = field.text().len();
                                field.select_range(0..all, cx);
                            });
                        }
                    }))
                    .child({
                        let search = kuvo_ui::SearchField::new("browser-address", &self.address).filled().dense();
                        let search = match self.zoom_menu(cx) {
                            Some(zoom) => search.trailing(zoom),
                            None => search,
                        };
                        match self.pages_menu(cx) {
                            Some(pages) => search.trailing(pages),
                            None => search,
                        }
                    }),
            )
    }

    /// The pages' menu, where there's more than one: which one shows.
    fn pages_menu(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.overview.is_some(){return None;}
        let group = self.panel.as_ref().map(|panel| panel.group.as_str()).or_else(|| self.agent_page.as_ref().map(|(group, _)| group.as_str()));
        let pages = self.pages.pages.iter().filter(|page| group.is_none_or(|group| page.panel.as_deref().is_none_or(|panel| panel == group))).cloned().collect::<Vec<_>>();
        let count = pages.len();
        if count < 2 {
            return None;
        }
        let trigger = kuvo_ui::Dropdown::new("browser-pages", count.to_string()).quiet().muted(true).text_size(TypeSize::Caption).tooltip("Pages");
        let showing = self.page().map(|page| page.target_id.clone());
        let this = cx.entity().downgrade();
        Some(
            PopoverMenu::new("browser-pages-menu", trigger, move |_, cx| {
                let (pages, showing, this) = (pages.clone(), showing.clone(), this.clone());
                cx.new(|cx| {
                    let mut menu = Menu::new(cx).width(px(300.));
                    for page in pages {
                        let this = this.clone();
                        let target_id = page.target_id.clone();
                        menu = menu.entry(
                            MenuEntry::new(page.name())
                                .detail(shown_address(&page.url))
                                .checked(Some(&page.target_id) == showing.as_ref())
                                .on_select(move |_, cx| {
                                    this.update(cx, |this, cx| this.pick(target_id.clone(), cx)).ok();
                                }),
                        );
                    }
                    menu
                })
            })
            .align_right()
            .centered(),
        )
    }

    fn page_area(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("browser-page")
            .debug_selector(|| "browser-page".into())
            .flex_1()
            .min_h_0()
            .key_context("BrowserPage")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.key_down(event, cx)))
            .on_action(cx.listener(|this, _: &Paste, _, cx| this.paste(cx)))
            .on_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| this.mouse_down(event, window, cx)))
            .on_mouse_up(GpuiButton::Left, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_up(GpuiButton::Right, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_up(GpuiButton::Middle, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_up_out(GpuiButton::Left, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_up_out(GpuiButton::Right, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_up_out(GpuiButton::Middle, cx.listener(|this, event: &MouseUpEvent, _, _| this.mouse_up(event)))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| this.mouse_move(event)))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, _| this.scroll(event)))
            .child(PageElement::new(cx.entity()))
    }

    /// The browser can't be shown: why, and Try Again (or Reconnect), found as `{selector}-retry`.
    fn state_page(&self, selector: &'static str, title: &'static str, detail: String, action: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        kuvo_ui::CouldntLoad::new(selector, title).then(detail).on_retry(cx.listener(|this, _, _, cx| this.try_again(cx))).retry_label(action).quiet()
    }
}

/// How far a picture's pixels may be from the size asked for and still be that size: a zoomed page's
/// own are whole numbers.
const NEAR: f32 = 2.;

/// Where a picture `width` by `height` is drawn at `rect`'s start, on a display of `scale`: pixel for
/// pixel.
fn sharp(rect: Bounds<Pixels>, width: u32, height: u32, scale: f32) -> Bounds<Pixels> {
    let on_pixel = |at: Pixels| px((f32::from(at) * scale).round() / scale);
    Bounds::new(point(on_pixel(rect.origin.x), on_pixel(rect.origin.y)), size(px(width as f32 / scale), px(height as f32 / scale)))
}

/// `rect`'s part where a picture `width` by `height` is drawn: as big as fits, keeping its shape,
/// centred (the rest is the panel's surface).
pub(crate) fn fitted(rect: Bounds<Pixels>, width: u32, height: u32) -> Bounds<Pixels> {
    let (room_x, room_y) = (f32::from(rect.size.width), f32::from(rect.size.height));
    if width == 0 || height == 0 {
        return Bounds::new(rect.origin, size(px(0.), px(0.)));
    }
    let fit = (room_x / width as f32).min(room_y / height as f32);
    let (drawn_x, drawn_y) = (width as f32 * fit, height as f32 * fit);
    Bounds::new(point(rect.origin.x + px((room_x - drawn_x) / 2.), rect.origin.y + px((room_y - drawn_y) / 2.)), size(px(drawn_x), px(drawn_y)))
}

/// An address as its field shows it: without `https://` or `http://`, nor a lone `/` after its
/// host; nothing for a blank page.
pub fn shown_address(url: &str) -> String {
    let url = url.trim();
    if url.is_empty() || url == "about:blank" {
        return String::new();
    }
    let bare = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://")).unwrap_or(url);
    match bare.strip_suffix('/') {
        Some(host) if !host.contains('/') && url != bare => host.to_owned(),
        _ => bare.to_owned(),
    }
}

/// Decodes a picture's JPEG into the pixels a window draws (BGRA).
fn decode(frame: Frame) -> Decoded {
    let image = page_image(&frame.jpeg).map(|pixels| Arc::new(RenderImage::new(vec![image::Frame::new(pixels)])));
    Decoded { frame, image }
}

// Chrome can send baseline 4:2:0 JPEGs with Y, Cb and Cr in separate scans. The image
// crate's zune-jpeg 0.5.15 accepts these but leaves alternating rows green.
fn page_image(jpeg: &[u8]) -> Option<image::RgbaImage> {
    let mut decoder = jpeg_decoder::Decoder::new(jpeg);
    decoder.read_info().ok()?;
    let info = decoder.info()?;
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    // The browser host caps the decoded picture at 7680 × 4320 pixels.
    if width > 7680 || height > 4320 {
        return None;
    }
    let bytes = decoder.decode().ok()?;
    let mut pixels = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, bytes)?),
        jpeg_decoder::PixelFormat::L8 => image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, bytes)?),
        _ => return None,
    }.into_rgba8();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Some(pixels)
}

fn hundredths(value: f64) -> f64 {
    (value * 100.).round() / 100.
}

fn button(button: GpuiButton) -> Option<MouseButton> {
    match button {
        GpuiButton::Left => Some(MouseButton::Left),
        GpuiButton::Right => Some(MouseButton::Right),
        GpuiButton::Middle => Some(MouseButton::Middle),
        _ => None,
    }
}

/// The modifiers held with the mouse: ⌘ as Control, as the keys send it.
fn modifiers(held: gpui::Modifiers) -> kuvo_box::browser_view::Modifiers {
    kuvo_box::browser_view::Modifiers { alt: held.alt, control: held.platform, meta: false, shift: held.shift }
}

impl Focusable for BrowserView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for BrowserView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus) {
            window.focus(&self.focus, cx);
        }
        let root = div().id("browser").debug_selector(|| "browser".into()).size_full().flex().flex_col();
        if !self.shown {
            return root.track_focus(&self.focus);
        }
        match self.state.clone() {
            BrowserState::Connecting => root.track_focus(&self.focus).child(kuvo_ui::small::LoadingLabel::new("browser-connecting", "Connecting…").fill()),
            BrowserState::NotRunning => {
                let page = self.state_page("browser-not-running", "Browser Not Running", "This computer’s browser isn’t running. It starts when an agent browses.".into(), "Try Again", cx);
                root.track_focus(&self.focus).child(page)
            }
            BrowserState::Unavailable => {
                let page = self.state_page("browser-unavailable", "No Browser Here Yet", "This computer’s browser can’t be shown here yet.".into(), "Try Again", cx);
                root.track_focus(&self.focus).child(page)
            }
            BrowserState::Failed(why) => {
                let page = self.state_page("browser-failed", "Couldn’t Reach the Browser", why, "Try Again", cx);
                root.track_focus(&self.focus).child(page)
            }
            BrowserState::Disconnected(why) => {
                let page = self.state_page("browser-disconnected", "Disconnected from the Browser", why.unwrap_or_else(|| "Its connection closed.".into()), "Reconnect", cx);
                root.track_focus(&self.focus).child(page)
            }
            BrowserState::Open => {
                let refused = self.refused.clone();
                let body = if self.overview.as_ref().is_some_and(|tabs| tabs.creating.is_some()) {
                    // Keep the field usable while the new page is on its way.
                    div().flex_1().into_any_element()
                } else if self.lost_address().is_some() {
                    self.lost_page(cx)
                } else if self.showing_tabs() {
                    self.overview_body(window, cx).into_any_element()
                } else if self.pages.pages.is_empty() {
                    div()
                        .debug_selector(|| "browser-no-pages".into())
                        .flex()
                        .flex_col()
                        .flex_1()
                        .track_focus(&self.focus)
                        .child(kuvo_ui::Empty::new("browser-no-pages", "No Pages Open").then("No page is open in this computer’s browser. Pages open here as agents browse.").quiet())
                        .into_any_element()
                } else {
                    div().relative().flex().flex_col().flex_1().min_h_0().child(self.page_area(cx)).children(self.prompt_bubble(cx)).into_any_element()
                };
                let passkey = self.page().and_then(|page| self.passkeys.notice(page));
                self.zoom_keys(root, cx).child(self.bar(cx))
                    .when_some(passkey, |root, words| {
                        root.child(div().flex_none().px(space::S3).child(kuvo_ui::Notice::said("browser-passkey", kuvo_ui::Tone::Warning, words))).child(kuvo_ui::Divider::horizontal())
                    })
                    .when_some(refused, |root, why| {
                        root.child(div().flex_none().px(space::S3).child(kuvo_ui::Notice::said("browser-refused", kuvo_ui::Tone::Error, why))).child(kuvo_ui::Divider::horizontal())
                    })
                    .child(body)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_is_drawn_as_big_as_fits_keeping_its_shape_centred() {
        let room = Bounds::new(point(px(10.), px(50.)), size(px(600.), px(400.)));
        // Wider than the room: bands above and below.
        assert_eq!(fitted(room, 1280, 800), Bounds::new(point(px(10.), px(62.5)), size(px(600.), px(375.))));
        // Taller: bands beside it.
        assert_eq!(fitted(room, 400, 800), Bounds::new(point(px(210.), px(50.)), size(px(200.), px(400.))));
    }

    #[test]
    fn a_picture_made_for_its_place_is_drawn_pixel_for_pixel() {
        // (A panel is rarely a whole number of points wide, nor starts on one.)
        for scale in [1., 1.25, 2.] {
            let room = Bounds::new(point(px(700.3), px(80.4)), size(px(579.7), px(640.6)));
            let (width, height) = ((580. * scale) as u32, (641. * scale) as u32);
            let drawn = sharp(room, width, height, scale);
            let on_display = |at: Pixels| f32::from(at) * scale;
            assert!((on_display(drawn.origin.x) - on_display(drawn.origin.x).round()).abs() < 0.001);
            assert!((on_display(drawn.size.width) - width as f32).abs() < 0.001 && (on_display(drawn.size.height) - height as f32).abs() < 0.001);
            // It covers its place, but for less than one of the display's pixels.
            assert!(on_display(drawn.right()) + 1. > on_display(room.right()) && on_display(drawn.bottom()) + 1. > on_display(room.bottom()));
        }
    }

    #[test]
    fn an_address_is_shown_as_browsers_show_it() {
        assert_eq!(shown_address("https://example.com/agent"), "example.com/agent");
        assert_eq!(shown_address("https://example.com/"), "example.com");
        assert_eq!(shown_address("http://localhost:3000/signup"), "localhost:3000/signup");
        assert_eq!(shown_address("file:///home/sam/report.html"), "file:///home/sam/report.html");
        assert_eq!(shown_address("about:blank"), "");
    }
}
