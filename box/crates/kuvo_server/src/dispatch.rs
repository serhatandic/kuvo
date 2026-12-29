use std::{future::Future, io, marker::PhantomData, pin::Pin, sync::Arc};

use futures_core::Stream;
use futures_util::StreamExt;
use http::{HeaderMap, HeaderValue, Method, StatusCode, header::CONTENT_TYPE};
use http_body_util::{BodyExt, Full, StreamBody, combinators::UnsyncBoxBody};
use hyper::body::{Bytes, Frame};
use kuvo_protocol::{
    ByteStatus, JsonStatus, PathValue, Route, RouteSpec,
    version::{ROUTE_VERSION, ROUTE_VERSION_HEADER, UnsupportedFormatVersion},
};
use serde::Serialize;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::{
    line::{LineHub, LineTiming},
    path,
    socket::Socket,
};

pub type Body = UnsyncBoxBody<Bytes, io::Error>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LocalOrigin {
    Direct,
    App,
    Mac,
    VaultHolder,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Http { origin: LocalOrigin, internal: bool },
    Ssh { internal: bool },
    AddressedSsh,
    Relay,
}

#[derive(Clone)]
pub struct Pairing {
    pub key: [u8; 32],
    pub id: String,
    pub name: String,
    pub desktop: bool,
    current: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl Pairing {
    /// The transport calls this only after authenticating the device. The check reads
    /// a current, in-memory pairing view and can revoke an established connection.
    pub fn verified(
        key: [u8; 32],
        id: String,
        name: String,
        desktop: bool,
        current: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            key,
            id,
            name,
            desktop,
            current: Arc::new(current),
        }
    }

    pub fn is_current(&self) -> bool {
        (self.current)()
    }
}

#[derive(Clone)]
pub enum Caller {
    Local(Transport),
    Paired {
        transport: Transport,
        pairing: Pairing,
    },
}

impl Caller {
    pub fn transport(&self) -> Transport {
        match self {
            Self::Local(transport) | Self::Paired { transport, .. } => *transport,
        }
    }

    pub fn pairing(&self) -> Option<&Pairing> {
        match self {
            Self::Paired { pairing, .. } => Some(pairing),
            Self::Local(_) => None,
        }
    }

    pub(crate) fn same_owner(&self, other: &Self) -> bool {
        match (self.pairing(), other.pairing()) {
            (Some(a), Some(b)) => a.key == b.key && a.id == b.id,
            (None, None) => self.transport() == other.transport(),
            _ => false,
        }
    }

    fn desktop(&self) -> bool {
        match self {
            Self::Paired { pairing, .. } => pairing.desktop,
            Self::Local(
                Transport::Ssh { .. }
                | Transport::Http {
                    origin: LocalOrigin::App | LocalOrigin::Mac,
                    ..
                },
            ) => true,
            Self::Local(_) => false,
        }
    }

    fn local(&self) -> bool {
        matches!(
            self,
            Self::Local(Transport::Http { .. } | Transport::Ssh { .. })
        )
    }
}

/// Additional authority required by a route. Setup and record authority can be
/// decided from area state using the authenticated caller carried in RouteCall.
#[derive(Clone, Copy)]
pub enum Access {
    Any,
    Local,
    LocalApp,
    Desktop,
    DesktopOrPaired,
    Internal,
}

impl Access {
    /// Check the same authority for an optional action within a compatibility route.
    pub fn admits(self, caller: &Caller) -> bool {
        match self {
            Self::Any => true,
            Self::Local => caller.local(),
            Self::LocalApp => matches!(
                caller,
                Caller::Local(Transport::Http {
                    origin: LocalOrigin::App | LocalOrigin::Mac,
                    ..
                })
            ),
            Self::Desktop => caller.desktop(),
            Self::DesktopOrPaired => caller.desktop() || caller.pairing().is_some(),
            Self::Internal => matches!(
                caller,
                Caller::Local(
                    Transport::Http { internal: true, .. } | Transport::Ssh { internal: true }
                )
            ),
        }
    }
}

#[derive(Clone)]
pub struct DispatchRequest {
    pub method: Method,
    /// Without a leading slash, with the route's query intact.
    pub path: String,
    pub headers: HeaderMap,
    pub body: Bytes,
    pub caller: Caller,
}

impl DispatchRequest {
    pub(crate) fn topic(&self, path: String) -> Self {
        Self {
            method: Method::GET,
            path,
            body: Bytes::new(),
            ..self.clone()
        }
    }
}

pub struct RouteCall<T> {
    pub request: DispatchRequest,
    pub body: T,
    pub cancel: CancellationToken,
    params: Vec<(&'static str, String)>,
    dispatcher: Dispatcher,
    extensions: http::Extensions,
}

impl<T> RouteCall<T> {
    /// The same authenticated dispatcher, for sections composed from existing routes.
    pub fn dispatcher(&self) -> Dispatcher {
        self.dispatcher.clone()
    }

    /// Server-created request authority, never decoded from wire headers or bodies.
    pub fn extension<U: Send + Sync + 'static>(&self) -> Option<&U> {
        self.extensions.get::<U>()
    }

    /// An encoded path segment matched by the generated route pattern.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.as_str())
    }
}

pub struct Reply {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Body,
}

impl Reply {
    /// Collect a whole reply in a route test, holding its actual bytes (including refusals)
    /// to the same contract as the client stand-in.
    pub async fn checked_body(self, method: &str, path: &str) -> Bytes {
        let content_type = self.headers.get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()).unwrap_or_default();
        let bytes = self.body.collect().await.expect("a whole route reply").to_bytes();
        kuvo_protocol::check_answer(method, path, self.status.as_u16(), content_type, &bytes)
            .unwrap_or_else(|error| panic!("{method} {path} {}: {error}", self.status));
        bytes
    }

    pub fn bytes(status: StatusCode, content_type: &'static str, bytes: impl Into<Bytes>) -> Self {
        let mut reply = Self {
            status,
            headers: HeaderMap::new(),
            body: Full::new(bytes.into())
                .map_err(|never| match never {})
                .boxed_unsync(),
        };
        reply
            .headers
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        reply
    }

    pub fn stream(
        status: StatusCode,
        content_type: &'static str,
        body: impl Stream<Item = io::Result<Bytes>> + Send + 'static,
    ) -> Self {
        let mut reply = Self {
            status,
            headers: HeaderMap::new(),
            body: StreamBody::new(body.map(|part| part.map(Frame::data))).boxed_unsync(),
        };
        reply
            .headers
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        reply
    }

    pub fn json(status: StatusCode, value: impl Serialize) -> Self {
        match serde_json::to_vec(&value) {
            Ok(bytes) => Self::bytes(status, "application/json", bytes),
            Err(error) => {
                Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).reply()
            }
        }
    }

    fn empty_json(status: StatusCode) -> Self {
        Self::bytes(status, "application/json", Bytes::from_static(b"{}"))
    }
}

pub struct Refusal(Reply);

impl Refusal {
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self::json(status, json!({ "message": message.into() }))
    }

    pub fn json(status: StatusCode, fields: impl Serialize) -> Self {
        Self(Reply::json(status, fields))
    }

    pub fn unsupported_record(error: UnsupportedFormatVersion) -> Self {
        Self::json(StatusCode::CONFLICT, error)
    }

    pub fn status(&self) -> StatusCode {
        self.0.status
    }

    pub fn reply(self) -> Reply {
        self.0
    }
}

pub struct RouteReply<R>(Reply, PhantomData<fn() -> R>);

/// Encoded line of a route whose declared response shape describes each item.
pub struct JsonLine<R, const STATUS: u16>(Bytes, PhantomData<fn() -> R>);

impl<R: JsonStatus<STATUS>, const STATUS: u16> JsonLine<R, STATUS> {
    pub fn new(value: <R as JsonStatus<STATUS>>::Body) -> io::Result<Self> {
        let mut bytes = serde_json::to_vec(&value)?;
        bytes.push(b'\n');
        Ok(Self(bytes.into(), PhantomData))
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    pub(crate) fn len(&self) -> usize {
        self.0.len()
    }
}

impl<R, const STATUS: u16> Clone for JsonLine<R, STATUS> {
    fn clone(&self) -> Self {
        Self(self.0.clone(), PhantomData)
    }
}

impl<R: RouteSpec> RouteReply<R> {
    /// Another route's answer passed on as it came: a route that only carries a read made
    /// elsewhere, with that read's own status, type and body.
    pub fn forwarded(reply: Reply) -> Self {
        Self(reply, PhantomData)
    }

    pub fn json<const STATUS: u16>(body: <R as JsonStatus<STATUS>>::Body) -> Self
    where
        R: JsonStatus<STATUS>,
    {
        Self(Reply::json(status(STATUS), body), PhantomData)
    }

    pub fn bytes<const STATUS: u16>(content_type: &'static str, body: impl Into<Bytes>) -> Self
    where
        R: ByteStatus<STATUS>,
    {
        Self(
            Reply::bytes(status(STATUS), content_type, body),
            PhantomData,
        )
    }

    pub fn stream<const STATUS: u16>(
        content_type: &'static str,
        body: impl Stream<Item = io::Result<Bytes>> + Send + 'static,
    ) -> Self
    where
        R: ByteStatus<STATUS>,
    {
        Self(
            Reply::stream(status(STATUS), content_type, body),
            PhantomData,
        )
    }

    pub fn ndjson<const STATUS: u16>(
        body: impl Stream<Item = io::Result<JsonLine<R, STATUS>>> + Send + 'static,
    ) -> Self
    where
        R: JsonStatus<STATUS>,
    {
        Self(
            Reply::stream(
                status(STATUS),
                "application/x-ndjson",
                body.map(|part| part.map(|line| line.0)),
            ),
            PhantomData,
        )
    }

    /// An answer that echoes records as they're kept, fields the route doesn't name and all, as the
    /// TypeScript box answers them (a project in `box/projects.json`). Only for a status the route
    /// answers in JSON; the caller builds the route's own fields itself.
    pub fn json_as_kept<const STATUS: u16>(value: serde_json::Value) -> Self
    where
        R: JsonStatus<STATUS>,
    {
        Self(Reply::json(status(STATUS), value), PhantomData)
    }

    /// Add transport metadata to an otherwise typed object answer.
    pub fn json_with<const STATUS: u16>(
        body: <R as JsonStatus<STATUS>>::Body,
        fields: impl IntoIterator<Item = (&'static str, serde_json::Value)>,
    ) -> Result<Self, serde_json::Error>
    where
        R: JsonStatus<STATUS>,
    {
        let mut body = serde_json::to_value(body)?;
        if let Some(object) = body.as_object_mut() {
            for (name, value) in fields {
                object.entry(name).or_insert(value);
            }
        }
        Ok(Self(Reply::json(status(STATUS), body), PhantomData))
    }

    pub fn headers_mut(&mut self) -> &mut HeaderMap {
        &mut self.0.headers
    }
}

fn status(value: u16) -> StatusCode {
    StatusCode::from_u16(value).expect("generated HTTP status")
}

type FutureReply = Pin<Box<dyn Future<Output = Reply> + Send>>;
type Handler = Box<
    dyn Fn(
            DispatchRequest,
            CancellationToken,
            Vec<(&'static str, String)>,
            Dispatcher,
            http::Extensions,
        ) -> FutureReply
        + Send
        + Sync,
>;
type Fallback = Box<dyn Fn(DispatchRequest, CancellationToken) -> FutureReply + Send + Sync>;
type ActivityReply = Pin<Box<dyn Future<Output = ()> + Send>>;
type Activity = Box<dyn Fn(&Caller) -> ActivityReply + Send + Sync>;

type SocketResult = Result<Socket, Refusal>;
type SocketHandler = Box<
    dyn Fn(DispatchRequest, CancellationToken) -> Pin<Box<dyn Future<Output = SocketResult> + Send>>
        + Send
        + Sync,
>;

struct Entry {
    route: &'static Route,
    method_only: bool,
    access: Access,
    handler: Handler,
}

#[derive(Default)]
pub struct Registry {
    entries: Vec<Entry>,
    engine: Option<Fallback>,
    /// `api/…` subtrees the box answers itself, ahead of the engine.
    own_api: Vec<(&'static str, Fallback)>,
    socket: Option<SocketHandler>,
    named_sockets: Vec<(&'static str, SocketHandler)>,
    activity: Option<Activity>,
    client_activity: Option<tokio::sync::watch::Sender<usize>>,
    app_lines: Option<tokio::sync::watch::Sender<usize>>,
    retired: Vec<Retired>,
}

/// Paths of routes that are gone, each answered 404 with why rather than an empty answer.
struct Retired {
    matches: fn(&str) -> bool,
    message: &'static str,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feature names on the routes installed so far. A service can advertise these
    /// together when all of its routes are available as soon as they are registered.
    pub fn route_features(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries
            .iter()
            .map(|entry| entry.route.feature)
            .filter(|name| !name.is_empty())
    }

    /// The number of admitted client requests/streams still being served. A short
    /// request releases its interest with its response; a followed line holds it
    /// until disconnected. Internal box/agent calls do not keep periodic work alive.
    pub fn client_activity(&mut self) -> tokio::sync::watch::Receiver<usize> {
        self.client_activity
            .get_or_insert_with(|| tokio::sync::watch::channel(0).0)
            .subscribe()
    }

    /// How many lines this computer's own app holds open here now: whether it's open at all,
    /// whatever version it is.
    pub fn app_lines(&mut self) -> tokio::sync::watch::Receiver<usize> {
        self.app_lines
            .get_or_insert_with(|| tokio::sync::watch::channel(0).0)
            .subscribe()
    }

    /// Observe the authenticated callers of admitted requests.
    pub fn observe_activity<F, Fut>(&mut self, activity: F)
    where
        F: Fn(&Caller) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        self.activity = Some(Box::new(move |caller| Box::pin(activity(caller))));
    }

    pub fn register<R, H, F>(&mut self, access: Access, handler: H)
    where
        R: RouteSpec,
        H: Fn(RouteCall<R::Body>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<RouteReply<R>, Refusal>> + Send + 'static,
    {
        self.register_decoded::<R, _, _, _>(
            access,
            |bytes| {
                serde_json::from_slice(bytes).map_err(|_| {
                    Refusal::new(StatusCode::BAD_REQUEST, "Send a valid request body.")
                })
            },
            handler,
        );
    }

    /// COMPAT(2027-03-11): A legacy route whose path is recognized only for its declared method.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn register_method_only<R, H, F>(&mut self, access: Access, handler: H)
    where
        R: RouteSpec,
        H: Fn(RouteCall<R::Body>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<RouteReply<R>, Refusal>> + Send + 'static,
    {
        self.register::<R, _, _>(access, handler);
        self.entries.last_mut().expect("route just registered").method_only = true;
    }

    /// COMPAT(2027-03-11): Use a route's compatibility decoder when it accepts a legacy body
    /// alongside its generated current form.
    /// Goes when all supported peers, clients and rollback releases use the replacement.
    pub fn register_decoded<R, D, H, F>(&mut self, access: Access, decode: D, handler: H)
    where
        R: RouteSpec,
        D: Fn(&[u8]) -> Result<R::Body, Refusal> + Send + Sync + 'static,
        H: Fn(RouteCall<R::Body>) -> F + Send + Sync + 'static,
        F: Future<Output = Result<RouteReply<R>, Refusal>> + Send + 'static,
    {
        assert!(
            !self
                .entries
                .iter()
                .any(|entry| std::ptr::eq(entry.route, R::ROUTE)),
            "route already registered: {} {}",
            R::ROUTE.method,
            R::ROUTE.path
        );
        debug_assert_ne!(R::ROUTE.relay, kuvo_protocol::RelaySize::Missing,
            "Missing answer size for {} {}", R::ROUTE.method, R::ROUTE.path);
        self.entries.push(Entry {
            route: R::ROUTE,
            method_only: false,
            access,
            handler: Box::new(move |request, cancel, params, dispatcher, extensions| {
                let bytes = if R::ROUTE.body.is_none() {
                    b"null"
                } else {
                    request.body.as_ref()
                };
                match decode(bytes) {
                    Ok(body) => {
                        let answer = handler(RouteCall {
                            request,
                            body,
                            cancel,
                            params,
                            dispatcher,
                            extensions,
                        });
                        Box::pin(async move {
                            answer.await.map_or_else(Refusal::reply, |typed| typed.0)
                        })
                    }
                    Err(error) => Box::pin(std::future::ready(error.reply())),
                }
            }),
        });
    }

    /// Register a service's routes together, with an admission check before any of its handlers
    /// run. Other services remain available while this one opens its saved data. The check may wait
    /// for that: a request whose client went is waited for no longer.
    pub fn guarded<T, F>(
        &mut self,
        check: impl Fn(&'static Route, &DispatchRequest) -> F + Send + Sync + 'static,
        register: impl FnOnce(&mut Self) -> T,
    ) -> T
    where
        F: Future<Output = Result<(), Refusal>> + Send + 'static,
    {
        let first = self.entries.len();
        let result = register(self);
        let check = Arc::new(check);
        for entry in &mut self.entries[first..] {
            let check = check.clone();
            let route = entry.route;
            let handler: Arc<Handler> = Arc::new(std::mem::replace(&mut entry.handler, Box::new(|_, _, _, _, _| {
                unreachable!("guard replaces the handler")
            })));
            entry.handler = Box::new(move |request, cancel, params, dispatcher, extensions| {
                let (checked, handler) = (check(route, &request), handler.clone());
                Box::pin(async move {
                    let checked = tokio::select! {
                        biased;
                        checked = checked => checked,
                        () = cancel.cancelled() => Err(Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "The request was given up on.")),
                    };
                    match checked {
                        Ok(()) => handler(request, cancel, params, dispatcher, extensions).await,
                        Err(refusal) => refusal.reply(),
                    }
                })
            });
        }
        result
    }

    /// Routes that are gone: a `kuvo/` path `matches` takes (without its query) is answered 404
    /// with `message`, whatever its method, where no route here takes it.
    pub fn retire(&mut self, matches: fn(&str) -> bool, message: &'static str) {
        self.retired.push(Retired { matches, message });
    }

    /// Engine passthrough has no fixed response shape.
    pub fn engine<F, Fut>(&mut self, handle: F)
    where
        F: Fn(DispatchRequest, CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Reply> + Send + 'static,
    {
        self.engine = Some(Box::new(move |request, cancel| {
            Box::pin(handle(request, cancel))
        }));
    }

    /// An `api/…` subtree (`prefix` and what's under it) the box answers itself: never passed on.
    pub fn own_api<F, Fut>(&mut self, prefix: &'static str, handle: F)
    where
        F: Fn(DispatchRequest, CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Reply> + Send + 'static,
    {
        self.own_api.push((
            prefix,
            Box::new(move |request, cancel| Box::pin(handle(request, cancel))),
        ));
    }

    pub fn sockets<F, Fut>(&mut self, handle: F)
    where
        F: Fn(DispatchRequest, CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = SocketResult> + Send + 'static,
    {
        assert!(
            self.socket.is_none(),
            "socket dispatcher already registered"
        );
        self.socket = Some(Box::new(move |request, cancel| {
            Box::pin(handle(request, cancel))
        }));
    }

    /// A named socket has its own handler, leaving the engine's PTY fallback alone.
    pub fn sockets_for<F, Fut>(&mut self, path: &'static str, handle: F)
    where
        F: Fn(DispatchRequest, CancellationToken) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = SocketResult> + Send + 'static,
    {
        assert!(!self.named_sockets.iter().any(|(name, _)| *name == path));
        self.named_sockets.push((
            path,
            Box::new(move |request, cancel| Box::pin(handle(request, cancel))),
        ));
    }

    /// A request's address with one spelling for each path; none for one that's refused.
    fn canonical(&self, path: &str) -> Option<String> {
        path::canonical(path, |route, name| self.names(route, name))
    }

    /// What `name` names in a request to `path`, as the routes there declare it, whatever their
    /// method. A `kuvo/` address no route here has reaches no handler: its values pass, so that it's
    /// answered as missing (404), which a newer client takes for an older computer.
    fn names(&self, path: &str, name: &str) -> Option<PathValue> {
        let at: Vec<_> = self.entries.iter()
            .filter_map(|entry| Some((parameters(entry.route.path, path)?.len(), entry.route)))
            .collect();
        let Some(closest) = at.iter().map(|(params, _)| *params).min() else {
            return path.starts_with("kuvo/").then_some(PathValue::Place);
        };
        at.iter().filter(|(params, _)| *params == closest)
            .flat_map(|(_, route)| route.paths)
            .find(|(declared, _)| *declared == name)
            .map(|(_, names)| *names)
    }

    /// Start with a line hub owned by this dispatcher. No process-global routes or lines.
    pub fn build(mut self, timing: LineTiming) -> Dispatcher {
        // The line looks through a weak dispatcher so its topic tasks cannot keep the server alive.
        let (hub, pending) = LineHub::channel(timing);
        hub.register(&mut self);
        let dispatcher = Dispatcher(Arc::new(self));
        pending.run(Arc::downgrade(&dispatcher.0));
        dispatcher
    }
}

struct ClientLease(tokio::sync::watch::Sender<usize>);
impl ClientLease {
    fn new(sender: &tokio::sync::watch::Sender<usize>) -> Self {
        sender.send_modify(|n| *n += 1);
        Self(sender.clone())
    }
}
impl Drop for ClientLease {
    fn drop(&mut self) {
        self.0.send_modify(|n| *n = n.saturating_sub(1));
    }
}
struct ClientBody {
    body: Body,
    _lease: ClientLease,
}

struct RentalBody {
    body: Body,
    _permit: kuvo_os::rental::Permit,
}
impl hyper::body::Body for RentalBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(mut self: Pin<&mut Self>, cx: &mut std::task::Context<'_>) -> std::task::Poll<Option<io::Result<Frame<Bytes>>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool { self.body.is_end_stream() }
    fn size_hint(&self) -> hyper::body::SizeHint { self.body.size_hint() }
}

/// A read the Settings handler makes with the original caller's authority.
/// Only the server can attach this, never a header sent by a client.
#[derive(Clone)]
pub struct SettingsRead;

// The line dispatches each topic separately and keeps its response open. A list
// topic that takes a permit here keeps it as long as the client stays connected.
// Unknown operations, editing, live conversation/file reads and terminals take a permit.
fn rental_passive(registry: &Registry, request: &DispatchRequest) -> bool {
    let Some(canonical) = registry.canonical(&request.path) else { return false; };
    let (path, query) = canonical.split_once('?').unwrap_or((&canonical, ""));
    if request.method == Method::POST && path == "kuvo/line/watch" { return true; }
    if !matches!(request.method, Method::GET | Method::HEAD) { return false; }
    // Settings search asks the accounts catalog for known rows. Its own request
    // to the agents starts no checks, unlike a full listing or refresh.
    if path == "kuvo/agents/api/integration" && query == "passive=1" { return true; }
    // A computer's own pages take a quiet permit for each reading, never for the
    // whole subscription. Other pages, e.g. Accounts, can start a provider.
    if path == "kuvo/settings" || matches!(path.strip_suffix("/events").unwrap_or(path),
        "kuvo/settings/tabs/overview" | "kuvo/settings/tabs/projects" |
        "kuvo/settings/tabs/storage" | "kuvo/settings/tabs/advanced" |
        "kuvo/settings/computer" | "kuvo/settings/worktrees" |
        "kuvo/settings/storage" | "kuvo/settings/advanced")
    { return true; }
    if path.starts_with("kuvo/setup/") { return true; }
    if matches!(path, "kuvo/work-queue" | "kuvo/work-queue/events") {
        // Only a glance uses the saved copy. A full view can run the GitHub CLI.
        // As in the queue's Query::read, the first value wins.
        return form_urlencoded::parse(query.as_bytes())
            .find(|(name, _)| name == "glance")
            .is_some_and(|(_, value)| value == "1");
    }
    matches!(path,
        "kuvo/info" | "kuvo/setup" | "kuvo/computers" | "kuvo/sessions/list" |
        "kuvo/line" | "kuvo/computers/events" | "kuvo/sessions/list/events" |
        "kuvo/work/events" |
        "kuvo/work/background" | "kuvo/work/background/events" | "kuvo/work/oversight" | "kuvo/work/oversight/events" |
        "kuvo/work/asks" | "kuvo/work/asks/events" | "kuvo/waiting" | "kuvo/waiting/events" |
        "kuvo/asks" | "kuvo/asks/events" | "kuvo/wakes" | "kuvo/wakes/events" |
        "kuvo/box/at-work" | "kuvo/box/at-work/events" |
        "kuvo/sessions/glance/events" | "kuvo/sessions/queues/events" | "kuvo/sessions/page" |
        "kuvo/projects" | "kuvo/bots" | "kuvo/bots/events" | "api/session" | "kuvo/agents/api/session" | "kuvo/notices" |
        "kuvo/notices/events" | "kuvo/events" | "kuvo/account/me" | "kuvo/account/subscriptions")
}

pub fn rental_refusal(reason: kuvo_os::rental::Blocked) -> Refusal {
    match reason {
        kuvo_os::rental::Blocked::Sleeping => Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "It’s going on standby. Try again in a moment: it wakes by itself."),
        kuvo_os::rental::Blocked::Unpaid => Refusal::new(StatusCode::PAYMENT_REQUIRED, "The rented computer's paid plan has ended or cannot be verified."),
    }
}
impl hyper::body::Body for ClientBody {
    type Data = Bytes;
    type Error = io::Error;
    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<io::Result<Frame<Bytes>>>> {
        Pin::new(&mut self.body).poll_frame(cx)
    }
    fn is_end_stream(&self) -> bool {
        self.body.is_end_stream()
    }
    fn size_hint(&self) -> hyper::body::SizeHint {
        self.body.size_hint()
    }
}

#[derive(Clone)]
pub struct Dispatcher(Arc<Registry>);

/// Internal services can refer to the resident's routes without keeping it alive.
#[derive(Clone)]
pub struct WeakDispatcher(std::sync::Weak<Registry>);

impl WeakDispatcher {
    pub fn upgrade(&self) -> Option<Dispatcher> {
        self.0.upgrade().map(Dispatcher)
    }
}

impl Dispatcher {
    /// The exact method/path pairs installed in this resident, including the line hub.
    /// Used by the desktop route conformance check in a disposable home.
    #[cfg(debug_assertions)]
    pub fn route_inventory(&self) -> Vec<(&'static str, &'static str)> {
        self.0
            .entries
            .iter()
            .map(|entry| (entry.route.method, entry.route.path))
            .chain(self.0.named_sockets.iter().map(|(path, _)| ("GET", *path)))
            .chain(self.0.own_api.iter().map(|(prefix, _)| ("API", *prefix)))
            .chain(self.0.socket.as_ref().map(|_| ("SOCKET", "")))
            .chain(self.0.engine.as_ref().map(|_| ("ENGINE", "api")))
            .collect()
    }

    pub fn downgrade(&self) -> WeakDispatcher {
        WeakDispatcher(Arc::downgrade(&self.0))
    }

    pub(crate) fn canonical(&self, path: &str) -> Option<String> {
        self.0.canonical(path)
    }

    pub(crate) fn from_registry(inner: Arc<Registry>) -> Self {
        Self(inner)
    }

    /// All transport entries enter here after transport authentication.
    pub async fn dispatch(&self, request: DispatchRequest, cancel: CancellationToken) -> Reply {
        self.dispatch_scoped(request, cancel, http::Extensions::new())
            .await
    }

    /// An internal composed route may carry authority it already established on the original request.
    pub async fn dispatch_scoped(
        &self,
        request: DispatchRequest,
        cancel: CancellationToken,
        extensions: http::Extensions,
    ) -> Reply {
        let _step = kuvo_telemetry::steps::step("kuvo_server::dispatch::dispatch_scoped");
        // Reject before dispatching a handler; a response stream owns the admission until it ends.
        let rental = if admissible(&request).is_ok() && !rental_passive(&self.0, &request) {
            // Resident-to-resident archive/list reads must not reset the user idle clock.
            // They still cross the same barrier, so a non-passive internal handler cannot
            // start after the drain has completed.
            let quiet = extensions.get::<SettingsRead>().is_some() ||
                matches!(request.method, Method::GET | Method::HEAD) && matches!(request.caller.transport(),
                    Transport::Http { internal: true, .. } | Transport::Ssh { internal: true });
            let admission = if request.method == Method::POST
                && self.0.canonical(&request.path).is_some_and(|path| path.split('?').next() == Some("kuvo/sessions"))
            {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(kuvo_os::rental::Blocked::Sleeping),
                    result = kuvo_os::rental::enter_start() => result,
                }
            } else if quiet { kuvo_os::rental::enter_quiet() } else { kuvo_os::rental::enter() };
            match admission {
                Ok(permit) => permit,
                Err(reason) => return rental_refusal(reason).reply(),
            }
        } else { None };
        let client = self
            .0
            .client_activity
            .as_ref()
            .filter(|_| {
                admissible(&request).is_ok()
                    && match request.caller.transport() {
                        Transport::Http {
                            internal: false,
                            origin: LocalOrigin::App | LocalOrigin::Mac | LocalOrigin::Direct,
                        }
                        | Transport::Ssh { internal: false } => true,
                        Transport::AddressedSsh | Transport::Relay => {
                            request.caller.pairing().is_some()
                        }
                        _ => false,
                    }
            })
            .map(ClientLease::new);
        let app_line = self
            .0
            .app_lines
            .as_ref()
            .filter(|_| {
                request.method == Method::GET
                    && Access::LocalApp.admits(&request.caller)
                    && request.path.split('?').next() == Some("kuvo/line")
            })
            .map(ClientLease::new);
        let mut answer = None;
        let mut reply = self.route(request, cancel, extensions, &mut answer).await;
        if let Some(answer) = answer {
            reply = answer.measure(reply);
        }
        if let Some(permit) = rental {
            reply.body = RentalBody { body: reply.body, _permit: permit }.boxed_unsync();
        }
        for lease in [client, app_line].into_iter().flatten() {
            reply.body = ClientBody {
                body: reply.body,
                _lease: lease,
            }
            .boxed_unsync();
        }
        reply.headers.insert(
            ROUTE_VERSION_HEADER,
            HeaderValue::from_static(ROUTE_VERSION),
        );
        reply
    }

    /// All socket transports enter here after transport authentication.
    pub async fn open_socket(
        &self,
        mut request: DispatchRequest,
        cancel: CancellationToken,
    ) -> SocketResult {
        admissible(&request)?;
        let _rental = kuvo_os::rental::enter().map_err(rental_refusal)?;
        if request.method != Method::GET || !request.body.is_empty() {
            return Err(unavailable_path());
        }
        if let Some(activity) = self.0.activity.as_ref() {
            activity(&request.caller).await;
        }
        // (No socket takes a folder in its address.)
        request.path = path::canonical(&request.path, |_, _| None).ok_or_else(unavailable_path)?;
        let route = request.path.split('?').next().unwrap_or_default();
        let handler = self
            .0
            .named_sockets
            .iter()
            .find(|(path, _)| *path == route)
            .map(|(_, handler)| handler)
            .or(self.0.socket.as_ref())
            .ok_or_else(unavailable_path)?;
        handler(request, cancel).await
    }

    async fn route(
        &self,
        mut request: DispatchRequest,
        cancel: CancellationToken,
        extensions: http::Extensions,
        answer: &mut Option<crate::answers::Answer>,
    ) -> Reply {
        if let Err(refusal) = admissible(&request) {
            return refusal.reply();
        }
        if let Some(activity) = self.0.activity.as_ref() {
            activity(&request.caller).await;
        }
        let Some(canonical) = self.0.canonical(&request.path) else {
            return unavailable_path().reply();
        };
        if request
            .method
            .as_str()
            .bytes()
            .any(|c| c.is_ascii_lowercase())
        {
            request.method =
                Method::from_bytes(request.method.as_str().to_ascii_uppercase().as_bytes())
                    .expect("uppercasing preserves a valid HTTP method");
        }
        let path = request.path.split('?').next().unwrap_or_default();
        let mut best = None;
        let mut specificity = None;
        for entry in &self.0.entries {
            if entry.method_only && request.method != entry.route.method {
                continue;
            }
            let Some(params) = parameters(entry.route.path, path) else {
                continue;
            };
            let count = params.len();
            if specificity.is_some_and(|current| count > current) {
                continue;
            }
            if specificity != Some(count) {
                specificity = Some(count);
                best = None;
            }
            if best.is_none()
                && (request.method == entry.route.method
                    || request.method == Method::HEAD && entry.route.method == "GET")
            {
                best = Some((entry, params));
            }
        }
        if let Some((entry, params)) = best {
            if entry.access.admits(&request.caller) {
                #[cfg(debug_assertions)]
                if let Some(name) = path::undeclared(&request.path, |name| entry.route.paths.iter().any(|(declared, _)| *declared == name)) {
                    let (method, path) = (entry.route.method, entry.route.path);
                    return Refusal::new(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("{method} {path} takes a folder or file in `{name}` and doesn't declare it, so it refuses every one on Windows. Add it to its `paths` (route-docs.json)."),
                    )
                    .reply();
                }
                *answer = crate::answers::Answer::matched(&request, &extensions, Some(entry.route));
                return (entry.handler)(request, cancel, params, self.clone(), extensions).await;
            }
            return Refusal::new(
                StatusCode::FORBIDDEN,
                "Open this from a paired Kuvo client.",
            )
            .reply();
        }
        let ours = canonical.split('?').next() == Some(path) && path.starts_with("kuvo/");
        if ours && let Some(retired) = self
            .0
            .retired
            .iter()
            .find(|retired| (retired.matches)(path))
        {
            return Refusal::new(StatusCode::NOT_FOUND, retired.message).reply();
        }
        if specificity.is_some() {
            return Reply::empty_json(StatusCode::METHOD_NOT_ALLOWED);
        }
        if ours {
            return Reply::empty_json(StatusCode::NOT_FOUND);
        }
        let canonical_route = canonical.split('?').next().unwrap_or_default();
        if canonical_route == "api" || canonical_route.starts_with("api/") {
            let own = self.0.own_api.iter().find(|(prefix, _)| {
                canonical_route
                    .strip_prefix(prefix)
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            });
            request.path = canonical;
            *answer = crate::answers::Answer::matched(&request, &extensions, None);
            if let Some((_, own)) = own {
                return own(request, cancel).await;
            }
            if let Some(engine) = &self.0.engine {
                return engine(request, cancel).await;
            }
            return Refusal::new(StatusCode::SERVICE_UNAVAILABLE, "OpenCode isn't running.")
                .reply();
        }
        unavailable_path().reply()
    }
}

fn admissible(request: &DispatchRequest) -> Result<(), Refusal> {
    let versions = request.headers.get_all(ROUTE_VERSION_HEADER);
    let mut versions = versions.iter();
    if let Some(value) = versions.next() {
        let value = value
            .to_str()
            .ok()
            .filter(|_| versions.next().is_none())
            .unwrap_or("");
        if let Some(error) = UnsupportedFormatVersion::for_route(Some(value)) {
            return Err(Refusal::json(StatusCode::BAD_REQUEST, error));
        }
    }
    match &request.caller {
        Caller::Local(_) if !request.caller.local() => {
            return Err(Refusal::new(
                StatusCode::FORBIDDEN,
                "Pair this device before connecting.",
            ));
        }
        Caller::Paired { pairing, .. } if !pairing.is_current() => {
            return Err(Refusal::new(
                StatusCode::FORBIDDEN,
                "This device’s pairing changed. Connect again.",
            ));
        }
        _ => {}
    }

    Ok(())
}

fn unavailable_path() -> Refusal {
    Refusal(Reply::bytes(
        StatusCode::FORBIDDEN,
        "text/plain",
        "That isn't available over the link.",
    ))
}

fn parameters(pattern: &'static str, path: &str) -> Option<Vec<(&'static str, String)>> {
    let mut params = Vec::new();
    let mut path = path.split('/');
    for part in pattern.split('/') {
        let value = path.next()?;
        if let Some(name) = part.strip_prefix(':') {
            if value.is_empty() {
                return None;
            }
            params.push((name, value.to_owned()));
        } else if part != value {
            return None;
        }
    }
    path.next().is_none().then_some(params)
}

#[cfg(test)]
#[path = "folder_tests.rs"]
mod folder_tests;
