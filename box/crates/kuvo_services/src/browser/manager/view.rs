//! The app's authenticated live browser view. Only the named view commands
//! are accepted here; the DevTools pipe isn't a client interface.
use super::{
    Browser, Living, Page, PanelTab, Tabs, preview_target_folder,
    prompts::{self, Prompts},
};
use crate::vault::Resident;
use base64::{Engine, engine::general_purpose::STANDARD};
use kuvo_protocol::routes::get_kuvo_browser_view as route;
use kuvo_server::socket::{Message, Socket};
use kuvo_server::{Access, DispatchRequest, Registry, RouteReply, Transport};
use serde_json::{Value, json};
mod cast;
mod fit;
pub(super) use fit::{CHANGED, LOADED, PageZoom, Shown};
use std::{
    collections::{HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::Duration,
};
use tokio::{
    sync::{Mutex, broadcast, mpsc},
    task::JoinSet,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

fn bad(message: impl Into<String>) -> io::Error {
    io::Error::other(message.into())
}
fn event(method: &str, params: Value) -> Value {
    json!({"method":method,"params":params,"formatVersion":1})
}
fn encode(mut value: Value) -> Message {
    value["formatVersion"] = json!(1);
    Message::Text((value.to_string() + "\n").into())
}
async fn send(socket: &Socket, value: Value) -> io::Result<()> {
    socket
        .send
        .send(encode(value))
        .await
        .map_err(|_| bad("The browser view closed."))
}
fn frame_message(meta: Value, jpeg: &[u8]) -> Message {
    let header = event("Kuvo.frame", meta).to_string();
    let mut bytes = Vec::with_capacity(4 + header.len() + jpeg.len());
    bytes.extend_from_slice(&(header.len() as u32).to_be_bytes());
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(jpeg);
    Message::Binary(bytes.into())
}
fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}
pub(super) fn id() -> String {
    let mut bytes = [0; 16];
    let _ = getrandom::fill(&mut bytes);
    hex::encode(bytes)
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Size {
    pub width: u32,
    pub height: u32,
    pub scale: f64,
    pub zoom: f64,
}
impl Default for Size {
    fn default() -> Self {
        Self {
            width: 1280,
            height: 800,
            scale: 2.0,
            zoom: 1.0,
        }
    }
}
/// The page layout and the transform Chrome actually installed for it.
#[derive(Clone, Copy)]
pub(super) struct Viewport {
    shown: Shown,
    surface_scale: f64,
}
pub(super) struct ViewerSize {
    pub target: String,
    size: Size,
    local: bool,
    used: Instant,
}
impl Tabs {
    // A zoom step starts from the same viewer's fitted size as the resize.
    fn viewer_size(&self, target: &str) -> Option<Size> {
        self.viewer_sizes.values().filter(|v| v.target == target)
            .max_by_key(|v| (v.local, v.used)).map(|v| v.size)
    }
}
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(super) struct ViewKey {
    target: String,
    /// Same output pixels, different page layout. Never reuse the old cast's queued frames.
    viewport: (u32, u32),
    width: u32,
    height: u32,
    scale: u32,
    quality: u32,
    local: bool,
}
#[derive(Clone)]
struct View {
    key: ViewKey,
    /// As its viewer asked, before anything was made smaller for the relay.
    asked: ViewKey,
    fps: f64,
    class: Arc<Capture>,
    pictures: tokio::sync::watch::Receiver<Option<Arc<Picture>>>,
    inflight: HashSet<u64>,
    last_sent: Option<Instant>,
    // Compare with what this viewer was sent, since viewers can skip
    // different captures while waiting for credit. Relay JPEGs are bounded.
    last_relay_frame: Option<(u64, Arc<Picture>)>,
}
pub(super) struct Capture {
    latest: tokio::sync::watch::Receiver<Option<Arc<Picture>>>,
    stop: CancellationToken,
}
impl ViewKey {
    // Zoomed out there is more text to encode. Zoomed in the enlarged glyphs
    // also cost more, but need fewer display pixels to stay readable.
    fn at_percent(&self, percent: u32) -> Self {
        let mut key = self.clone();
        if !key.local && percent != 100 {
            key.quality = (key.quality * 3 / 5).max(20);
            if percent > 100 {
                key.scale = key.scale * 3 / 4;
            }
        }
        key
    }
}
impl View {
    fn viewport(&mut self, params: &Value, live: &Arc<Living>) {
        let size = (params["width"].as_u64().unwrap_or_default() as u32, params["height"].as_u64().unwrap_or_default() as u32);
        if size == self.key.viewport { return; }
        self.asked.viewport = size;
        self.key = self.asked.at_percent(params["percent"].as_u64().unwrap_or(100) as u32);
        self.class = live.class(&self.key, true);
        self.pictures = self.class.latest.clone();
    }
    // Fit the relay's single-message limit. Compress the JPEG before
    // sacrificing display pixels, without changing the page's viewport.
    fn smaller_frames(&mut self, live: &Arc<Living>) {
        if self.key.quality > 20 {
            self.key.quality = self.key.quality.saturating_sub(15).max(20);
        } else if self.key.scale > 100 {
            self.key.scale = (self.key.scale * 80 / 100).max(100);
        } else {
            self.key.width = (self.key.width * 4 / 5).max(100);
            self.key.height = (self.key.height * 4 / 5).max(100);
        }
        self.class = live.class(&self.key, false);
        self.pictures = self.class.latest.clone();
    }
}
#[derive(PartialEq)]
struct Picture {
    jpeg: Vec<u8>,

    width: u32,
    height: u32,
    x: f64,
    y: f64,
}
fn finite(value: &Value, default: f64, min: f64, max: f64) -> f64 {
    value.as_f64().unwrap_or(default).clamp(min, max)
}
pub(super) enum Resize {
    Viewer,
    StartAction { accept_dialog: bool },
    EndAction,
}

impl Living {
    // Serialize the action boundaries with Chrome's resize calls. A viewer can
    // update its request during an action, but the page stays put until it ends.
    pub(super) async fn resize(self: &Arc<Self>, target: &str, change: Resize) -> io::Result<()> {
        let _gate = self.resize_gate.lock().await;
        let mut tabs = self.tabs.lock().await;
        match change {
            Resize::StartAction { accept_dialog } => {
                tabs.working.insert(target.to_owned(), accept_dialog);
            }
            Resize::EndAction => {
                tabs.working.remove(target);
            }
            Resize::Viewer if tabs.working.contains_key(target) => return Ok(()),
            Resize::Viewer => {}
        }
        // Chrome has one viewport per page. Other viewers fit that viewport
        // into their own frames. An unwatched page needs sizing only on use.
        let (shown, by) = match tabs.viewer_size(target) {
            Some(size) => (Shown::of(size, tabs.zooms.get(target)), "viewer"),
            None if matches!(change, Resize::StartAction { .. }) => (Shown::plain(Size::default()), "agent"),
            None => return Ok(()),
        };
        let before = tabs.sizes.get(target).copied();
        if before.map(|v| v.shown) == Some(shown) {
            return Ok(());
        }
        let Some(session) = tabs.attached.get(target).cloned() else {
            return Ok(()); // The action or viewer closed the tab.
        };
        drop(tabs);
        // (A zoom only chosen now that was fitted before moves nothing in the page.)
        let surface_scale = if let Some(previous) = before.filter(|v| Shown { chosen: shown.chosen, ..v.shown } == shown) {
            previous.surface_scale
        } else {
            let scale = self.pipe.set_viewport(&session, shown).await?;
            self.pipe
                .call(
                    "Emulation.setPageScaleFactor",
                    json!({"pageScaleFactor":shown.asked.zoom}),
                    Some(&session),
                )
                .await?;
            scale
        };
        self.tabs.lock().await.sizes.insert(target.to_owned(), Viewport { shown, surface_scale });
        let mut said = shown.said(target);
        said["by"] = json!(by);
        self.tell("Kuvo.viewport", said);
        Ok(())
    }

    /// The viewer and agent both point in CSS pixels. Chrome takes the
    /// position on its surface, but scroll distances stay in CSS pixels.
    pub(super) async fn dispatch_mouse(&self, page: &Page, mut args: Value) -> io::Result<Value> {
        let scale = self.tabs.lock().await.sizes.get(&page.target).map_or(1., |v| v.surface_scale);
        if scale != 1. {
            for axis in ["x", "y"] {
                if let Some(position) = args[axis].as_f64() {
                    args[axis] = json!(position * scale);
                }
            }
        }
        self.pipe.call("Input.dispatchMouseEvent", args, Some(&page.session)).await
    }
    pub(super) fn dirty(&self, _target: &str) {
        self.changed.notify_waiters();
    }
}
impl Browser {
    pub fn register_view(&self, routes: &mut Registry) {
        routes.register::<route::Spec, _, _>(Access::Any, move |_| async move {
            Ok(RouteReply::json_as_kept::<426>(
                json!({"message":"Open this route as a WebSocket."}),
            ))
        });
        let browser = self.clone();
        routes.sockets_for("kuvo/browser/view", move |request, cancel| {
            let browser = browser.clone();
            async move {
                let relay = matches!(request.caller.transport(), Transport::Relay);
                let (client, server) = Socket::pair();
                let panel = request.path.split_once('?').and_then(|(_, query)| {
                    url::form_urlencoded::parse(query.as_bytes())
                        .find(|(name, _)| name == "panelTabs")
                        .map(|(_, panel)| panel.into_owned())
                });
                tokio::spawn(async move {
                    let result = if let Some(panel) = panel {
                        // Discovery never launches Chrome just to show a conversation's panel.
                        let pages = match browser.existing_panel(&panel).await {
                            Ok(Some(lease)) => lease.live.page_facts().await,
                            Ok(None) => json!({"pages":[]}),
                            Err(error) => {
                                let _ = send(
                                    &server,
                                    event(
                                        "Kuvo.error",
                                        json!({"kind":"failed","message":error.to_string()}),
                                    ),
                                )
                                .await;
                                return;
                            }
                        };
                        let tabs = pages["pages"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|page| page["panel"].as_str() == Some(&panel))
                            .map(|page| page["panelTab"].clone())
                            .collect::<Vec<_>>();
                        send(&server, event("Kuvo.panelTabs", json!({"tabs":tabs}))).await
                    } else {
                        serve(browser, server, relay, request, cancel).await
                    };
                    if let Err(error) = result {
                        eprintln!("Browser view closed: {error}");
                    }
                });
                Ok(client)
            }
        });
    }
}
async fn serve(
    browser: Browser,
    mut socket: Socket,
    relay: bool,
    request: DispatchRequest,
    cancel: CancellationToken,
) -> io::Result<()> {
    let lease = match tokio::select! {result=browser.acquire()=>result,()=cancel.cancelled()=>return Ok(())}
    {
        Ok(lease) => lease,
        Err(error) => {
            send(
                &socket,
                event(
                    "Kuvo.error",
                    json!({"kind":"failed","message":error.to_string()}),
                ),
            )
            .await?;
            let _ = socket.send.send(Message::Close(None)).await;
            return Ok(());
        }
    };
    let live = &lease.live;
    let stopping = live.pipe.stopping();
    live.refresh_targets().await?;
    live.publish().await;
    let mut events = browser.events.subscribe();
    let connection = id();
    let mut tabs = live.tabs.lock().await;
    tabs.viewers += 1;
    let workers = tabs.working.keys().map(|target|json!({"targetId":target,"session":tabs.claims.get(target).map(|c|&c.session)})).collect::<Vec<_>>();
    let status = json!({"working":!workers.is_empty(),"pages":tabs.working.keys().collect::<Vec<_>>(),"workers":workers});
    let hello = event(
        "Kuvo.hello",
        json!({"targetId":tabs.active,"status":status,"version":"dev","keeper":51,"build":"native","idleStop":true,"asks":live.asks.pending(),"viewers":tabs.viewers,"held":tabs.held.keys().collect::<Vec<_>>(),"holdMacs":tabs.hold_macs,"passkeys":tabs.passkeys}),
    );
    let count = tabs.viewers;
    drop(tabs);
    live.tell("Kuvo.viewers", json!({"count":count}));
    let _viewing = Viewer {
        live: live.clone(),
        connection: connection.clone(),
    };
    send(&socket, hello).await?;
    send(&socket, event("Kuvo.pages", live.page_facts().await)).await?;
    let local = matches!(request.caller.transport(), Transport::Http { .. });
    let panel = prompts::client(&request).then(|| Panel {
        request,
        vault: browser
            .vault
            .lock()
            .ok()
            .map(|vault| vault.clone())
            .unwrap_or_default(),
        prompts: Arc::new(Mutex::new(Prompts::default())),
    });
    let mut prompt_due = false;
    let mut expiry = tokio::time::interval(Duration::from_secs(1));
    let mut view: Option<View> = None;

    let mut frame_id = 0u64;

    let mut queue = VecDeque::<Value>::new();
    let mut actions = JoinSet::new();

    loop {
        // Frame delivery is independent of the ordered input and navigation calls.
        if actions.is_empty()
            && let Some(message) = queue.pop_front()
        {
            let live = live.clone();
            let output = socket.send.clone();
            let connection = connection.clone();
            let mut working_view = view.clone();
            let panel = panel.clone();

            let replaces = message["method"] == "Kuvo.view";
            actions.spawn(async move {
                let result = command(
                    &live,
                    &output,
                    &connection,
                    &message,
                    &mut working_view,
                    local,
                    panel.as_ref(),
                )
                .await;
                if let Some(panel) = panel.as_ref() {
                    panel.flush(&output).await;
                }
                (message, replaces, working_view, result)
            });
        }
        if prompt_due && actions.is_empty() && queue.is_empty() {
            prompt_due = false;
            if let (Some(panel), Some(view)) = (panel.clone(), view.clone()) {
                let live = live.clone();
                let connection = connection.clone();
                let output = socket.send.clone();
                actions.spawn(async move {
                    panel.offer(&live, &view, &connection, &output).await;
                    (Value::Null, false, Some(view), Ok(json!({})))
                });
            }
        }
        tokio::select! {
            _=expiry.tick(), if panel.is_some()=>{
                let expired = panel.as_ref().and_then(|panel| panel.prompts.try_lock().ok().map(|mut state|{
                    if prompts::client(&panel.request) { state.expire(); } else { state.close(); }
                    state.drain_closed()
                })).unwrap_or_default();
                for event in expired { send(&socket,event).await?; }
            },
            ()=cancel.cancelled()=>break Ok(()),
            ()=stopping.cancelled()=>break Ok(()),
            message=socket.receive.recv()=>{
                let Some(message)=message else{break Ok(());};
                let Message::Text(text)=message else {break Ok(());};
                for line in text.lines(){
                    let Ok(message)=serde_json::from_str::<Value>(line)else{return Err(bad("Unreadable view command."));};
                    if message.get("formatVersion").is_some_and(|v|v!=0&&v!=1){return Err(bad("Unsupported view format."));}
                    let method=text_of_method(&message);
                    // Credit and an answer to a page's dialog cannot wait behind the call
                    // that is waiting for the displayed picture or that same dialog.
                    let urgent=matches!(method,"Kuvo.frameAck"|"Kuvo.frameDropped"|"Kuvo.dialogAnswer"|"Kuvo.pages")
                        || method=="Kuvo.go"&&message["params"]["stop"]==true;
                    if urgent {
                        let result=command(live,&socket.send,&connection,&message,&mut view,local,None).await;
                        reply(&socket,&message,result).await?;
                    } else {
                        if queue.len()>=32 {
                            // A slow navigation or dialog can leave input waiting. Refuse
                            // only the excess command, not the viewer's entire socket.
                            // Keep reading so frame credit and dialog answers can get through.
                            reply(&socket,&message,Err(bad("Too many pending view commands."))).await?;
                        } else {
                            queue.push_back(message);
                        }
                    }
                }
            },
            completed=actions.join_next(),if !actions.is_empty()=>{

                if let Some(Ok((message,replaces,working_view,result)))=completed {
                    if replaces && result.is_ok() {
                        view=working_view;
                        let mut tabs = live.tabs.lock().await;
                        tabs.sharing.remove(&connection);
                        if let Some(current) = &view
                            && let Some(session) = message["params"]["session"].as_str().filter(|s| !s.is_empty())
                            && tabs.panel_tabs.contains_key(&current.key.target)
                        {
                            tabs.sharing.insert(connection.clone(), (session.into(), current.key.target.clone()));
                        }
                        prompt_due=panel.is_some() && view.is_some();
                    }
                    if message["method"]=="Kuvo.go" && result.is_ok() && panel.is_some() && view.is_some() {prompt_due=true;}
                    reply(&socket,&message,result).await?;
                }
            },
            said=events.recv()=>match said{Ok(value)=>{
                if value["method"]=="Kuvo.pages" && panel.is_some() && view.is_some() { prompt_due=true; }
                if value["method"]=="Kuvo.viewport" && let Some(view)=view.as_mut().filter(|v|value["params"]["targetId"]==v.key.target) {
                    view.viewport(&value["params"], live);
                }
                if value["method"]!="Kuvo.external" || view.as_ref().is_some_and(|v|value["params"]["targetId"]==v.key.target) {send(&socket,value).await?;}
            },Err(broadcast::error::RecvError::Lagged(_))=>{prompt_due=panel.is_some()&&view.is_some();send(&socket,event("Kuvo.pages",live.page_facts().await)).await?;},Err(_)=>break Ok(())},
            picture=async {
                let Some(current)=view.as_mut().filter(|v|v.inflight.len()<2) else {
                    return std::future::pending().await;
                };
                if let Some(last)=current.last_sent {
                    tokio::time::sleep_until(last+Duration::from_secs_f64(1.0/current.fps)).await;
                }
                if current.pictures.changed().await.is_err() {
                    return std::future::pending().await;
                }
                // Another command can win the select while we wait for room.
                // Keep the change pending and take the newest picture once
                // there is a slot, without repeatedly building a full frame.
                current.pictures.mark_changed();
                let slot=socket.send.reserve().await;
                (slot,current.pictures.borrow_and_update().clone())
            }=>{
                let (Ok(slot),picture)=picture else {break Ok(())};
                let (Some(viewing),Some(picture))=(view.as_mut(),picture) else {continue};
                if relay && picture.jpeg.len()>59000 {
                    viewing.smaller_frames(live);
                    continue;
                }
                if viewing.last_relay_frame.as_ref().is_some_and(|(_,last)|last==&picture) {
                    continue;
                }
                frame_id+=1;
                let frame=frame_message(json!({"targetId":viewing.key.target,"frameId":frame_id,"width":picture.width,"height":picture.height,"scrollX":picture.x,"scrollY":picture.y}),&picture.jpeg);
                slot.send(frame);
                viewing.last_sent=Some(Instant::now());
                viewing.inflight.insert(frame_id);
                if relay {
                    viewing.last_relay_frame=Some((frame_id,picture));
                }
            }
        }
    }
}
fn text_of_method(message: &Value) -> &str {
    message["method"].as_str().unwrap_or_default()
}
async fn reply(socket: &Socket, message: &Value, result: io::Result<Value>) -> io::Result<()> {
    if let Some(id) = message.get("id") {
        let answer = match result {
            Ok(value) => json!({"id":id,"result":value}),
            Err(error) => json!({"id":id,"error":{"message":error.to_string()}}),
        };
        send(socket, answer).await?;
    }
    Ok(())
}
struct Viewer {
    live: Arc<Living>,
    connection: String,
}
impl Drop for Viewer {
    fn drop(&mut self) {
        let live = self.live.clone();
        let connection = self.connection.clone();
        tokio::spawn(async move {
            let mut tabs = live.tabs.lock().await;
            tabs.sharing.remove(&connection);
            tabs.viewers = tabs.viewers.saturating_sub(1);
            let count = tabs.viewers;
            let released_view = tabs
                .viewer_sizes
                .remove(&connection)
                .map(|viewer| viewer.target);
            let held: Vec<_> = tabs
                .held
                .iter()
                .filter(|(_, who)| *who == &connection)
                .map(|(target, _)| target.clone())
                .collect();
            drop(tabs);
            live.tell("Kuvo.viewers", json!({"count":count}));
            if let Some(target) = released_view {
                let _ = live.resize(&target, Resize::Viewer).await;
            }
            // Retain the user's hold across a brief disconnect, as with the panel waking from sleep.
            if held.is_empty() {
                return;
            }
            let weak = Arc::downgrade(&live);
            let stopping = live.pipe.stopping();
            drop(live);
            tokio::select! {
                ()=stopping.cancelled()=>return,
                ()=tokio::time::sleep(Duration::from_secs(600))=>{},
            }
            let Some(live) = weak.upgrade() else {
                return;
            };
            if !live.pipe.running() {
                return;
            }
            let mut tabs = live.tabs.lock().await;
            for target in held {
                if tabs.held.get(&target) == Some(&connection) {
                    tabs.held.remove(&target);
                    tabs.hold_macs.remove(&target);
                }
            }
            let held = tabs.held.keys().cloned().collect::<Vec<_>>();
            drop(tabs);
            live.tell("Kuvo.held", json!({"pages":held}));
            live.changed.notify_waiters();
            live.publish().await;
        });
    }
}
fn host_port(input: &str) -> bool {
    let head = input.split(['/', '?', '#']).next().unwrap_or_default();
    head.rsplit_once(':').is_some_and(|(host, port)| {
        !host.is_empty()
            && !port.is_empty()
            && port.bytes().all(|b| b.is_ascii_digit())
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-:[]".contains(&b))
    })
}
#[derive(Clone)]
struct Panel {
    request: DispatchRequest,
    vault: Weak<Resident>,
    prompts: Arc<Mutex<Prompts>>,
}
impl Panel {
    async fn flush(&self, output: &mpsc::Sender<Message>) {
        let events = self.prompts.lock().await.drain_closed();
        for event in events {
            let _ = output.send(encode(event)).await;
        }
    }
    async fn offer(
        &self,
        live: &Arc<Living>,
        view: &View,
        connection: &str,
        output: &mpsc::Sender<Message>,
    ) {
        let Some(resident) = self.vault.upgrade() else {
            return;
        };
        let target = &view.key.target;
        let (exists, loading) = {
            let tabs = live.tabs.lock().await;
            (
                tabs.targets.iter().any(|t| &t.target_id == target),
                tabs.loading.contains_key(target),
            )
        };
        if !exists {
            self.prompts.lock().await.close();
        } else if loading {
            self.prompts.lock().await.navigating();
        } else if let Ok(page) = live.attach(target).await {
            let offer = self
                .prompts
                .lock()
                .await
                .offer(live, &page, connection, &resident, &self.request)
                .await;
            self.flush(output).await;
            if let Some(event) = offer {
                let _ = output.send(encode(event)).await;
            }
        }
        self.flush(output).await;
    }
}
async fn command(
    live: &Arc<Living>,
    socket: &mpsc::Sender<Message>,
    connection: &str,
    message: &Value,
    view: &mut Option<View>,
    local: bool,
    panel: Option<&Panel>,
) -> io::Result<Value> {
    let name = text(&message["method"]);
    let params = &message["params"];
    let target = params["targetId"]
        .as_str()
        .or_else(|| view.as_ref().map(|v| v.key.target.as_str()));
    match name {
        "Kuvo.pages" => return Ok(live.page_facts().await),
        "Kuvo.preview" => {
            let id = params["targetId"].as_str().ok_or_else(|| bad("Choose a tab."))?;
            let expected = params["url"].as_str().unwrap_or_default();
            let page = live.attach(id).await?;
            let size = live.tabs.lock().await.sizes.get(id).map(|v| v.shown.page()).unwrap_or_default();
            let result = async {
                if live.address(&page).await != expected {
                    return None;
                }
                let metrics = live
                    .pipe
                    .call("Page.getLayoutMetrics", json!({}), Some(&page.session))
                    .await
                    .ok()?;
                let viewport = &metrics["cssVisualViewport"];
                let width = viewport["clientWidth"].as_f64().unwrap_or(size.width as f64).max(1.);
                let height = viewport["clientHeight"].as_f64().unwrap_or(size.height as f64).max(1.);
                let scale = (512. / width).min(384. / height).min(size.scale) / size.scale;
                let clip = json!({"width":width,"height":height,"scale":scale,
                    "x":viewport["pageX"].as_f64().unwrap_or_default(),"y":viewport["pageY"].as_f64().unwrap_or_default()});
                let picture = live
                    .pipe
                    .call(
                        "Page.captureScreenshot",
                        json!({"format":"jpeg","quality":58,"captureBeyondViewport":false,"clip":clip}),
                        Some(&page.session),
                    )
                    .await
                    .ok()?;
                if live.address(&page).await != expected {
                    return None;
                }
                picture["data"]
                    .as_str()
                    .filter(|data| local || data.len() < 55000)
                    .map(str::to_owned)
            };
            let data = tokio::time::timeout(Duration::from_secs(2), result)
                .await
                .ok()
                .flatten();
            return Ok(json!({"preview":{"targetId":id,"url":expected,"data":data}}));
        }
        "Kuvo.moveTab" | "Kuvo.pinTab" => {
            let id = params["targetId"].as_str().ok_or_else(|| bad("Choose a tab."))?;
            let pin = if name == "Kuvo.pinTab" {
                Some(
                    params["pinned"]
                        .as_bool()
                        .ok_or_else(|| bad("Choose whether to pin the tab."))?,
                )
            } else {
                None
            };
            let mut tabs = live.tabs.lock().await;
            tabs.arrange(id, pin, params["before"].as_str())?;
            drop(tabs);
            live.publish().await;
            return Ok(json!({}));
        }
        "Kuvo.closeTab" => {
            let id = params["targetId"].as_str().ok_or_else(|| bad("Choose a tab."))?;
            let _gate = live.panel_gate.lock().await;
            if live.tabs.lock().await.open(id) {
                live.close_page(id).await?;
            }
            return Ok(json!({}));
        }
        "Kuvo.newPanelTab" => {
            let group = params["panel"]
                .as_str()
                .ok_or_else(|| bad("Give the panel's conversation."))?
                .to_owned();
            let id = params["tab"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| bad("Give the panel's tab ID."))?
                .to_owned();
            let live = live.clone();
            // Finish recording ownership even if the requesting socket goes away.
            return tokio::spawn(async move {
                let _gate = live.panel_gate.lock().await;
                let existing = {
                    let tabs = live.tabs.lock().await;
                    if tabs.closed_panel_tabs.contains(&id) {
                        return Err(bad("That panel tab is closed."));
                    }
                    match tabs.panel_tabs.iter().find(|(_, tab)| tab.id == id) {
                        Some((target, tab)) if tab.group == group => Some(target.clone()),
                        Some(_) => return Err(bad("That tab belongs to another panel.")),
                        None => None,
                    }
                };
                let target = if let Some(target) = existing {
                    target
                } else {
                    // Record ownership immediately, before attaching or refreshing,
                    // so a failed attachment cannot turn the retry into another tab.
                    let target = live.create_target().await?;
                    live.tabs.lock().await.panel_tabs.insert(
                        target.clone(), PanelTab { group, id },
                    );
                    target
                };
                live.refresh_targets().await?;
                live.use_page(&target, None).await?;
                Ok(json!({"targetId":target}))
            })
            .await
            .map_err(io::Error::other)?;
        }
        "Kuvo.newPreviewTab" => {
            let group = params["panel"]
                .as_str()
                .ok_or_else(|| bad("Give the panel's conversation."))?
                .to_owned();
            let id = params["tab"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| bad("Give the panel's tab ID."))?
                .to_owned();
            let path = params["path"]
                .as_str()
                .ok_or_else(|| bad("Give the file's path."))?
                .to_owned();
            let live = live.clone();
            return tokio::spawn(async move {
                let _gate = live.panel_gate.lock().await;
                let existing = {
                    let tabs = live.tabs.lock().await;
                    if tabs.closed_panel_tabs.contains(&id) {
                        return Err(bad("That panel tab is closed."));
                    }
                    match tabs.panel_tabs.iter().find(|(_, tab)| tab.id == id) {
                        Some((target, tab)) if tab.group == group => Some(target.clone()),
                        Some(_) => return Err(bad("That tab belongs to another panel.")),
                        None => None,
                    }
                };
                if let Some(target) = existing {
                    if !live.tabs.lock().await.preview_targets.contains_key(&target) {
                        return Err(bad("That panel tab isn’t a file preview."));
                    }
                    return Ok(json!({"targetId":target}));
                }
                let (file, folder) = preview_target_folder(&path)?;
                if live.secret_places.holds(&file) {
                    return Err(bad("Kuvo’s browser never opens its own private files."));
                }
                let file_url = url::Url::from_file_path(kuvo_os::files::node_real_path(file))
                    .map_err(|_| bad("That file can't be opened as a page."))?
                    .to_string();
                let target = live.create_preview_target(&folder).await?;
                live.tabs.lock().await.panel_tabs.insert(
                    target.clone(),
                    PanelTab { group, id },
                );
                let opened = async {
                    live.refresh_targets().await?;
                    let page = live.use_page(&target, None).await?;
                    live.navigate(&page, &file_url).await?;
                    live.navigation_state(&page).await;
                    Ok::<(), io::Error>(())
                }
                .await;
                if let Err(error) = opened {
                    let context = {
                        let mut tabs = live.tabs.lock().await;
                        let context = tabs
                            .preview_targets
                            .get(&target)
                            .map(|preview| preview.context.clone());
                        tabs.panel_tabs.remove(&target);
                        tabs.forget(&target);
                        if let Some(context) = &context
                            && tabs.preview_targets.values().all(|preview| preview.context != *context)
                        {
                            tabs.preview_contexts.remove(context);
                            tabs.preview_roots.remove(context);
                            tabs.preview_awaiting.remove(context);
                        }
                        context
                    };
                    let _ = live
                        .pipe
                        .call("Target.closeTarget", json!({"targetId":target}), None)
                        .await;
                    if let Some(context) = context {
                        let _ = live
                            .pipe
                            .call(
                                "Target.disposeBrowserContext",
                                json!({"browserContextId":context}),
                                None,
                            )
                            .await;
                    }
                    return Err(error);
                }
                Ok(json!({"targetId":target}))
            })
            .await
            .map_err(io::Error::other)?;
        }
        "Kuvo.closePanelTab" => {
            let id = params["tab"]
                .as_str()
                .ok_or_else(|| bad("Give the panel's tab ID."))?
                .to_owned();
            let live = live.clone();
            return tokio::spawn(async move {
                let _gate = live.panel_gate.lock().await;
                let target = {
                    let mut tabs = live.tabs.lock().await;
                    tabs.closed_panel_tabs.insert(id.clone());
                    tabs.panel_tabs
                        .iter()
                        .find(|(_, tab)| tab.id == id)
                        .map(|(target, _)| target.clone())
                };
                if let Some(target) = target {
                    live.close_page(&target).await?;
                }
                Ok(json!({}))
            })
            .await
            .map_err(io::Error::other)?;
        }
        "Kuvo.frameAck" | "Kuvo.frameDropped" => {
            if let Some(view) = view.as_mut()
                && let Some(id) = params["frameId"].as_u64()
            {
                if view.inflight.remove(&id) && name == "Kuvo.frameDropped" {
                    if view.last_relay_frame.as_ref().is_some_and(|(last, _)| *last == id) {
                        view.last_relay_frame = None;
                    }
                    if !local && text(&params["reason"]) == "oversize" {
                        view.smaller_frames(live);
                    }
                    view.pictures.mark_changed();
                }
            }
            return Ok(json!({}));
        }
        "Kuvo.view" => {
            if let Some(panel) = panel
                && view.as_ref().map(|v| v.key.target.as_str()) != params["targetId"].as_str()
            {
                panel.prompts.lock().await.close();
            }
            let Some(target) = params["targetId"].as_str() else {
                *view = None;
                let old = live.tabs.lock().await.viewer_sizes.remove(connection);
                if let Some(old) = old {
                    let _ = live.resize(&old.target, Resize::Viewer).await;
                }
                return Ok(json!({}));
            };
            // A viewer following another viewer or a bot must not steal
            // selection back when a delayed resize arrives.
            let p = if params["follow"] == true {
                live.attach(target).await?
            } else {
                live.use_page(target, None).await?
            };
            live.tabs.lock().await.seen.insert(target.to_owned());
            let width = finite(&params["width"], 1280., 100., 3840.).round() as u32;
            let height = finite(&params["height"], 800., 100., 2160.).round() as u32;
            // Start at display scale even for a narrow remote pane. Stay
            // within the desktop decoder's 7680 × 4320 limit.
            let limit = (7680. / width as f64).min(4320. / height as f64).min(4.);
            let scale = finite(&params["scale"], 1., 1., limit);
            let quality = if local {
                88
            } else {
                finite(&params["quality"], 75., 20., 90.).round() as u32
            };
            let zoom = finite(&params["zoom"], 1., 0.25, 5.);
            let size = Size {
                width,
                height,
                scale,
                zoom,
            };
            live.zoom_known(target).await?;
            let old = live.tabs.lock().await.viewer_sizes.insert(
                connection.into(),
                ViewerSize {
                    target: target.into(),
                    size,
                    local,
                    used: Instant::now(),
                },
            );
            if let Some(old) = old
                && old.target != target
            {
                let _ = live.resize(&old.target, Resize::Viewer).await;
            }
            live.resize(&p.target, Resize::Viewer).await?;
            live.fit_soon(target, fit::SETTLED);
            let actual = live.tabs.lock().await.sizes.get(target).map(|v| v.shown);
            if let Some(actual) = actual.filter(|shown| *shown != Shown::plain(size)) {
                socket.send(encode(event("Kuvo.viewport", actual.said(target)))).await.map_err(|_| bad("The browser view closed."))?;
            }
            let page = actual.as_ref().map_or(size, Shown::page);
            let asked = ViewKey {
                target: target.into(),
                viewport: (page.width, page.height),
                width,
                height,
                scale: (scale * 100.).round() as u32,
                quality,
                local,
            };
            let key = asked.at_percent(actual.map_or(100, |shown| shown.percent));
            let class = live.class(&key, true);
            *view = Some(View {
                asked,
                key,
                fps: if local {
                    finite(&params["maxFps"], 60., 1., 60.)
                } else {
                    finite(&params["maxFps"], 15., 1., 15.)
                },
                pictures: class.latest.clone(),
                class,
                inflight: HashSet::new(),
                last_sent: None,
                last_relay_frame: None,
            });
            return Ok(json!({}));
        }
        _ => {}
    }
    let target = target
        .ok_or_else(|| bad("That page is closed."))?
        .to_owned();
    // Input belongs to this socket's installed view. Check before attaching
    // or dispatching, including when there is no view or it was stopped.
    if matches!(name, "Kuvo.input" | "Kuvo.zoom" | "Kuvo.upload" | "Kuvo.dialogAnswer")
        && view.as_ref().is_none_or(|current| current.key.target != target)
    {
        return Err(bad("That tab isn’t shown here."));
    }
    if !live
        .tabs
        .lock()
        .await
        .targets
        .iter()
        .any(|t| t.target_id == target)
    {
        return Err(bad("That page is closed."));
    }
    let p = live.attach(&target).await?;
    match name {
        "Kuvo.hold" => {
            let mut tabs = live.tabs.lock().await;
            if params["on"] == true {
                tabs.held.insert(target.clone(), connection.into());
                if let Some(mac) = params["mac"].as_str() {
                    tabs.hold_macs.insert(target.clone(), mac.into());
                } else {
                    tabs.hold_macs.remove(&target);
                }
            } else if tabs.held.get(&target).is_some_and(|who| who == connection)
                || params["mac"].as_str().is_some_and(|mac| {
                    tabs.hold_macs
                        .get(&target)
                        .is_some_and(|known| known == mac)
                })
            {
                tabs.held.remove(&target);
                tabs.hold_macs.remove(&target);
            }
            let held = tabs.held.keys().cloned().collect::<Vec<_>>();
            drop(tabs);
            live.tell("Kuvo.held", json!({"pages":held}));
            live.changed.notify_waiters();
            live.publish().await;
        }
        "Kuvo.zoom" => live.zoom(&target, text(&params["to"])).await?,
        "Kuvo.claim" => {
            let Some(session) = params["session"].as_str() else {
                return Ok(json!({"ok":false}));
            };
            let _gate = live.panel_gate.lock().await;
            let mut tabs = live.tabs.lock().await;
            let ok = tabs.available_to(&target, Some(session)) && !tabs.held.contains_key(&target);
            if ok {
                tabs.use_for_session(&target, session);
            }
            drop(tabs);
            live.publish().await;
            return Ok(json!({"ok":ok}));
        }
        "Kuvo.dialogAnswer" => {
            if !params["accept"].is_boolean() {
                return Err(bad("Give a dialog answer and optional prompt text."));
            }
            let mut answer = json!({"accept":params["accept"]});
            if let Some(prompt) = params["promptText"].as_str() {
                answer["promptText"] = json!(prompt);
            }
            live.pipe
                .call("Page.handleJavaScriptDialog", answer, Some(&p.session))
                .await?;
        }
        "Kuvo.go" => {
            if params["stop"] != true
                && let Some(panel) = panel
            {
                panel.prompts.lock().await.close();
            }
            if let Some(input) = params["input"].as_str() {
                let input = input.trim();
                if ["javascript:", "data:", "blob:"]
                    .iter()
                    .any(|prefix| input.to_lowercase().starts_with(prefix))
                {
                    return Err(bad("That address cannot be opened here."));
                }
                if !host_port(input)
                    && let Ok(url) = url::Url::parse(input)
                    && !matches!(url.scheme(), "http" | "https" | "file" | "about")
                {
                    socket
                        .send(encode(event(
                            "Kuvo.external",
                            json!({"targetId":target,"url":input}),
                        )))
                        .await
                        .map_err(|_| bad("The browser view closed."))?;
                } else {
                    live.go(&p, input).await?;
                }
            } else if params["back"] == true || params["forward"] == true {
                let history = live
                    .pipe
                    .call("Page.getNavigationHistory", json!({}), Some(&p.session))
                    .await?;
                let at = history["currentIndex"].as_i64().unwrap_or(0)
                    + if params["back"] == true { -1 } else { 1 };
                if let Some(entry) = usize::try_from(at)
                    .ok()
                    .and_then(|at| history["entries"].as_array()?.get(at))
                {
                    live.pipe
                        .call(
                            "Page.navigateToHistoryEntry",
                            json!({"entryId":entry["id"]}),
                            Some(&p.session),
                        )
                        .await?;
                }
            } else {
                live.pipe
                    .call(
                        if params["stop"] == true {
                            "Page.stopLoading"
                        } else {
                            "Page.reload"
                        },
                        json!({}),
                        Some(&p.session),
                    )
                    .await?;
            }
            live.navigation_state(&p).await;
        }
        "Kuvo.input" => {
            if let Some(viewer) = live.tabs.lock().await.viewer_sizes.get_mut(connection) {
                viewer.used = Instant::now();
            }
            let _ = live.resize(&p.target, Resize::Viewer).await;
            let kind = text(&params["kind"]);
            let method = match kind {
                "mouse" | "wheel" => "Input.dispatchMouseEvent",
                "key" => "Input.dispatchKeyEvent",
                "text" => "Input.insertText",
                "compose" => "Input.imeSetComposition",
                _ => return Err(bad("Unknown input kind.")),
            };
            let mut args = params.as_object().cloned().unwrap_or_default();
            args.remove("kind");
            args.remove("targetId");
            if kind == "wheel" {
                args.insert("type".into(), json!("mouseWheel"));
            }
            if let Some(modifiers) = args.get("modifiers").and_then(Value::as_array) {
                let bits = modifiers.iter().fold(0, |bits, key| {
                    bits | match text(key) {
                        "alt" => 1,
                        "control" => 2,
                        "meta" => 4,
                        "shift" => 8,
                        _ => 0,
                    }
                });
                args.insert("modifiers".into(), json!(bits));
            }
            let manual = if let Some(panel) = panel
                && view.as_ref().is_some_and(|v| v.key.target == target)
                && panel.vault.upgrade().is_some()
            {
                panel
                    .prompts
                    .lock()
                    .await
                    .before_input(live, &p, connection, &panel.request, params)
                    .await
            } else {
                None
            };
            let result = if method == "Input.dispatchMouseEvent" {
                live.dispatch_mouse(&p, Value::Object(args)).await
            } else {
                live.pipe.call(method, Value::Object(args), Some(&p.session)).await
            };
            if let (Some(panel), Some(manual)) = (panel, manual) {
                let offer = panel
                    .prompts
                    .lock()
                    .await
                    .after_input(live, manual, result.is_ok())
                    .await;
                panel.flush(socket).await;
                if let Some(mut event) = offer {
                    if let Some(name) = panel.vault.upgrade().and_then(|vault| vault.computer_name()) {
                        event["params"]["computer"] = json!(name);
                    }
                    socket
                        .send(encode(event))
                        .await
                        .map_err(|_| bad("The browser view closed."))?;
                }
            }
            result.map_err(|_| bad("Couldn't send input to this page."))?;
        }
        "Kuvo.passwordUse" | "Kuvo.passwordSave" | "Kuvo.passwordDismiss" => {
            let panel = panel
                .filter(|panel| prompts::client(&panel.request))
                .filter(|_| view.as_ref().is_some_and(|v| v.key.target == target))
                .ok_or_else(|| bad("Open this sign-in in your browser to answer."))?;
            let vault = panel
                .vault
                .upgrade()
                .ok_or_else(|| bad("The vault is unavailable."))?;
            let mut prompts = panel.prompts.lock().await;
            match name {
                "Kuvo.passwordUse" => {
                    prompts
                        .use_saved(live, &p, &vault, &panel.request, params)
                        .await?
                }
                "Kuvo.passwordSave" => {
                    return prompts.save(live, &p, &vault, &panel.request, params).await;
                }
                "Kuvo.passwordDismiss" if params["never"] == true => prompts.never_save(live, &p, params).await?,
                _ => prompts.dismiss(params["promptId"].as_str().unwrap_or_default()),
            }
        }
        "Kuvo.upload" => {
            let Some(files) = params["files"].as_array() else {
                return Err(bad("No file chooser."));
            };
            let node = live
                .tabs
                .lock()
                .await
                .choosers
                .get(&target)
                .copied()
                .ok_or_else(|| bad("No file chooser."))?;
            let directory = tempfile::Builder::new()
                .prefix("upload-")
                .tempdir_in(live.home.join("browser/tmp"))?;
            let mut paths = Vec::<PathBuf>::new();
            let mut count = 0usize;
            for file in files {
                let name = Path::new(text(&file["name"]))
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|n| !matches!(*n, "." | ".."))
                    .ok_or_else(|| bad("Files need a name and base64 text."))?;
                let data = text(&file["data"]);
                if data.len() > 70 * 1024 * 1024 {
                    return Err(bad("Files exceed 50 MB."));
                }
                let data = STANDARD.decode(data).map_err(io::Error::other)?;
                count += data.len();
                if count > 50 * 1024 * 1024 {
                    return Err(bad("Files exceed 50 MB."));
                }
                let path = directory.path().join(name);
                kuvo_store::files::write_secret(&path, &data)?;
                paths.push(path);
            }
            live.pipe
                .call(
                    "DOM.setFileInputFiles",
                    json!({"files":paths,"backendNodeId":node}),
                    Some(&p.session),
                )
                .await?;
            let mut tabs = live.tabs.lock().await;
            tabs.choosers.remove(&target);
            tabs.uploads
                .entry(target.clone())
                .or_default()
                .push(directory);
        }
        _ => return Err(bad("Unknown view command.")),
    }
    live.dirty(&target);
    Ok(json!({}))
}
