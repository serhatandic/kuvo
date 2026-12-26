use kuvo_os::timer_fires::{self, Timer};
use std::{
    convert::Infallible,
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, ready},
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{Request, Response, StatusCode, Version, header};
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::{
    body::{Bytes, Frame, Incoming, SizeHint},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use kuvo_protocol::version::{ROUTE_VERSION, ROUTE_VERSION_HEADER};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
    time::{self, Instant},
};
use tokio_tungstenite::{
    WebSocketStream,
    tungstenite::{handshake::derive_accept_key, protocol::Role},
};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::{
    Body, Caller, DispatchRequest, Dispatcher, LocalOrigin, Refusal, Reply, Transport, path,
};

/// The most one request may carry. Above what any client sends (an agent's tool call with its
/// files inline is held to 32 MB, another computer's request to 16 MB), so only a client gone
/// wrong meets it, and the box never holds more than this for one request.
pub(crate) const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Clone)]
pub(crate) enum Routes {
    Open(Dispatcher),
    Starting {
        health: Bytes,
        pending: tokio::sync::watch::Receiver<Option<Dispatcher>>,
    },
}

pub(crate) async fn serve(
    socket: TcpStream,
    authorization: Arc<str>,
    dispatcher: Routes,
    leaving: CancellationToken,
) {
    let _ = socket.set_nodelay(true);
    let socket = Arc::new(socket);
    let socket_shutdown = leaving.clone();
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(Duration::from_secs(65))
        .serve_connection(
            TokioIo::new(Socket(socket.clone())),
            service_fn(move |request| {
                let authorization = authorization.clone();
                let dispatcher = dispatcher.clone();
                let socket = socket.clone();
                let shutdown = socket_shutdown.clone();
                async move {
                    Ok::<_, Infallible>(
                        answer(request, &authorization, dispatcher, socket, shutdown).await,
                    )
                }
            }),
        )
        .with_upgrades();
    tokio::pin!(connection);
    tokio::select! {
        _ = &mut connection => {},
        () = leaving.cancelled() => {
            connection.as_mut().graceful_shutdown();
            let _ = connection.await;
        }
    }
}

struct ResponseBody {
    inner: Body,
    _cancel: Option<DropGuard>,
}

impl hyper::body::Body for ResponseBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<io::Result<Frame<Bytes>>>> {
        Pin::new(&mut self.inner).poll_frame(cx)
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}

fn empty(status: StatusCode) -> Response<ResponseBody> {
    let body = Full::default()
        .map_err(|never| match never {})
        .boxed_unsync();
    let mut response = Response::new(ResponseBody {
        inner: body,
        _cancel: None,
    });
    *response.status_mut() = status;
    response
}

/// Why a request's body wasn't taken.
#[derive(Debug, PartialEq, Eq)]
enum Unread {
    TooLarge,
    Broken,
}

/// The whole body, if it's at most `limit` bytes: one that goes on past it stops being read there.
async fn take_body<B>(body: B, limit: usize) -> Result<Bytes, Unread>
where
    B: hyper::body::Body,
    B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
{
    match Limited::new(body, limit).collect().await {
        Ok(body) => Ok(body.to_bytes()),
        Err(error) if error.is::<LengthLimitError>() => Err(Unread::TooLarge),
        Err(_) => Err(Unread::Broken),
    }
}

/// Refused before it's read in full: the answer says why, and the connection closes after it.
fn too_large() -> Response<ResponseBody> {
    let Reply {
        status,
        mut headers,
        body,
    } = Refusal::new(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!(
            "That's more than Kuvo takes in one request ({} MB).",
            MAX_BODY >> 20
        ),
    )
    .reply();
    headers.insert(
        header::CONNECTION,
        "close".parse().expect("connection header"),
    );
    let mut response = Response::new(ResponseBody {
        inner: body,
        _cancel: None,
    });
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

async fn answer(
    mut request: Request<Incoming>,
    authorization: &str,
    dispatcher: Routes,
    socket: Arc<TcpStream>,
    shutdown: CancellationToken,
) -> Response<ResponseBody> {
    let mut given = request.headers().get_all(header::AUTHORIZATION).iter();
    if !given
        .next()
        .is_some_and(|given| bool::from(given.as_bytes().ct_eq(authorization.as_bytes())))
        || given.next().is_some()
    {
        return empty(StatusCode::UNAUTHORIZED);
    }
    let dispatcher = match dispatcher {
        Routes::Open(dispatcher) => dispatcher,
        Routes::Starting { health, mut pending } => {
            // The keeper (including the released one) asks directly. An app's
            // info request needs the real features and account, like any other
            // request. Never accept its body or send a provisional reply here.
            if request.method() == http::Method::GET
                && request.uri().path() == "/kuvo/info"
                && pending.borrow().is_none()
                && !request.headers().contains_key("x-kuvo-from")
                && !request.headers().contains_key("x-kuvo-route-version")
                && !request.headers().contains_key(header::UPGRADE)
            {
                let mut response = empty(StatusCode::OK);
                response.body_mut().inner = Full::new(health).map_err(|never| match never {}).boxed_unsync();
                response.headers_mut().insert(header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
                response.headers_mut().insert(header::CONNECTION, http::HeaderValue::from_static("close"));
                return response;
            }
            let Ok(ready) = pending.wait_for(Option::is_some).await else {
                return empty(StatusCode::SERVICE_UNAVAILABLE);
            };
            ready.clone().expect("waiting for the dispatcher")
        }
    };
    let upgrade = request
        .headers()
        .contains_key(header::UPGRADE)
        .then(|| hyper::upgrade::on(&mut request));
    let (head, body) = request.into_parts();
    let Some(path) = head
        .uri
        .path_and_query()
        .and_then(|path| path::canonical(path.as_str()))
    else {
        return empty(StatusCode::FORBIDDEN);
    };
    let declared = head
        .headers
        .get(header::CONTENT_LENGTH)
        .and_then(|length| length.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_BODY as u64) {
        return too_large();
    }
    let body = match take_body(body, MAX_BODY).await {
        Ok(body) => body,
        Err(Unread::TooLarge) => return too_large(),
        Err(Unread::Broken) => return empty(StatusCode::BAD_REQUEST),
    };
    let origin = match head
        .headers
        .get("x-kuvo-from")
        .and_then(|value| value.to_str().ok())
    {
        Some("app") => LocalOrigin::App,
        Some("mac") => LocalOrigin::Mac,
        _ => LocalOrigin::Direct,
    };
    let internal = head
        .headers
        .get("x-kuvo-internal")
        .is_some_and(|value| value == "1");
    let request = DispatchRequest {
        method: head.method,
        path,
        headers: head.headers,
        body,
        caller: Caller::Local(Transport::Http { origin, internal }),
    };
    if let Some(upgrade) = upgrade {
        return upgrade_socket(request, dispatcher, upgrade, shutdown.child_token()).await;
    }
    let cancel = CancellationToken::new();
    let guard = cancel.clone().drop_guard();
    let reply = dispatcher.dispatch(request, cancel);
    let Reply {
        status,
        mut headers,
        body,
    } = if head.version == Version::HTTP_11 {
        tokio::pin!(reply);
        let beat = Duration::from_secs(20);
        let mut pulse = timer_fires::interval_at(Timer::WireHttp, Instant::now() + beat, beat);
        pulse.set_missed_tick_behavior(time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                ready = &mut reply => break ready,
                _ = pulse.tick() => {
                    if processing(&socket).await.is_err() {
                        return empty(StatusCode::BAD_GATEWAY);
                    }
                }
            }
        }
    } else {
        reply.await
    };
    headers.insert(
        "keep-alive",
        "timeout=5".parse().expect("keep-alive header"),
    );
    let mut response = Response::new(ResponseBody {
        inner: body,
        _cancel: Some(guard),
    });
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

async fn upgrade_socket(
    request: DispatchRequest,
    dispatcher: Dispatcher,
    upgrade: hyper::upgrade::OnUpgrade,
    cancel: CancellationToken,
) -> Response<ResponseBody> {
    let headers = &request.headers;
    let key = headers.get(header::SEC_WEBSOCKET_KEY).filter(|key| {
        key.as_bytes().len() == 24
            && STANDARD
                .decode(key.as_bytes())
                .is_ok_and(|key| key.len() == 16)
    });
    let connection = headers.get_all(header::CONNECTION).iter().any(|value| {
        value.to_str().is_ok_and(|value| {
            value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("upgrade"))
        })
    });
    let valid = headers
        .get(header::UPGRADE)
        .is_some_and(|value| value.as_bytes().eq_ignore_ascii_case(b"websocket"))
        && headers
            .get(header::SEC_WEBSOCKET_VERSION)
            .is_some_and(|value| value == "13")
        && connection;
    let Some(key) = key.filter(|_| valid) else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let accept = derive_accept_key(key.as_bytes());
    let guard = cancel.clone().drop_guard();
    let browser =
        request.path.trim_start_matches('/').split('?').next() == Some("kuvo/browser/view");
    let socket = match dispatcher.open_socket(request, cancel.clone()).await {
        Ok(socket) => socket,
        Err(error) => {
            let Reply {
                status,
                mut headers,
                body,
            } = error.reply();
            headers.insert(
                ROUTE_VERSION_HEADER,
                ROUTE_VERSION.parse().expect("route version header"),
            );
            return Response::builder()
                .status(status)
                .body(ResponseBody {
                    inner: body,
                    _cancel: Some(guard),
                })
                .map(|mut response| {
                    *response.headers_mut() = headers;
                    response
                })
                .expect("valid socket refusal");
        }
    };
    tokio::spawn(async move {
        let _guard = guard;
        if let Ok(stream) = upgrade.await {
            let websocket = WebSocketStream::from_raw_socket(
                TokioIo::new(stream),
                Role::Server,
                browser.then(|| {
                    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
                        .max_message_size(Some(72 * 1024 * 1024))
                        .max_frame_size(Some(72 * 1024 * 1024))
                }),
            )
            .await;
            let _ = socket.bridge(websocket, cancel).await;
        }
    });
    let mut response = empty(StatusCode::SWITCHING_PROTOCOLS);
    let headers = response.headers_mut();
    headers.insert(
        header::UPGRADE,
        "websocket".parse().expect("websocket header"),
    );
    headers.insert(
        header::CONNECTION,
        "Upgrade".parse().expect("connection header"),
    );
    headers.insert(
        header::SEC_WEBSOCKET_ACCEPT,
        accept.parse().expect("base64 accept header"),
    );
    headers.insert(
        ROUTE_VERSION_HEADER,
        ROUTE_VERSION.parse().expect("route version header"),
    );
    response
}

/// Hyper serves all final HTTP responses. Its server API has no arbitrary 1xx
/// response. While this request still owns the slot and has read its entire body,
/// write the complete informational frame before releasing a final response.
async fn processing(socket: &TcpStream) -> io::Result<()> {
    let mut message: &[u8] = b"HTTP/1.1 102 Processing\r\n\r\n";
    while !message.is_empty() {
        socket.writable().await?;
        match socket.try_write(message) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(sent) => message = &message[sent..],
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Share the socket with the service's informational writer without duplicating
/// its operating system descriptor. Hyper owns all normal reads and writes.
struct Socket(Arc<TcpStream>);

impl AsyncRead for Socket {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        target: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        loop {
            ready!(self.0.poll_read_ready(cx))?;
            match self.0.try_read(target.initialize_unfilled()) {
                Ok(read) => {
                    target.advance(read);
                    return Poll::Ready(Ok(()));
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Poll::Ready(Err(error)),
            }
        }
    }
}

impl AsyncWrite for Socket {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        loop {
            ready!(self.0.poll_write_ready(cx))?;
            match self.0.try_write(bytes) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                result => return Poll::Ready(result),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    // No clone escapes the connection or its service future. Closing the last
    // owner closes both directions. Keep Hyper's final writes ahead of this poll.
    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;
    use http_body_util::StreamBody;

    fn chunks(
        count: usize,
        size: usize,
    ) -> impl hyper::body::Body<Data = Bytes, Error = io::Error> {
        StreamBody::new(stream::iter((0..count).map(move |_| {
            Ok::<_, io::Error>(Frame::data(Bytes::from(vec![b'x'; size])))
        })))
    }

    #[tokio::test]
    async fn a_body_sent_without_its_length_is_read_only_up_to_the_cap() {
        assert_eq!(take_body(chunks(4, 1024), 4096).await.unwrap().len(), 4096);
        assert_eq!(
            take_body(chunks(5, 1024), 4096).await,
            Err(Unread::TooLarge)
        );
    }
}
