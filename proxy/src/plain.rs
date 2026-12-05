//! Plain HTTP to what the private network allowlist admits, and only there: one request, read and framed by hyper as
//! an HTTP/1 server on the client's side, sent by hyper as an HTTP/1 client on the vetted connection to its origin,
//! and its response back, after which the connection closes. Hyper frames both ways (a `Content-Length`, chunks, a
//! body that ends as the origin closes, `100 Continue` for a client that waits for it), so a byte reaches the origin
//! only as part of that one request, and none of a second: a client that sends another gets nothing for it.
//!
//! The request goes in origin form with its own `Host`; neither the proxy's headers nor any hop-by-hop one (those its
//! `Connection` names included) goes on, either way. A response that switches protocols, which nothing asked for (an
//! `Upgrade` never goes on), is answered 502. Nothing moving for the idle timeout ends it, as a tunnel does.

use std::io;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty};
use hyper::body::Incoming;
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode, Version};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::time::{Instant, sleep_until};

use crate::log::Record;
use crate::request::{Host, parse_authority};
use crate::upstream::Boxed;

type Body = BoxBody<Bytes, hyper::Error>;

/// The most each side's connection buffers, either way: with the proxy's tunnel limit, well within its memory.
const MAX_BUFFER: usize = 64 * 1024;

/// The hop-by-hop and proxy headers that never go on, either way; besides them, whatever a `Connection` names.
const HOP: [&str; 11] = [
    "connection",
    "proxy-connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-authentication-info",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
    "expect",
];

/// Takes the hop-by-hop headers out (see [`HOP`]): hyper frames the message again from its body.
fn strip(headers: &mut HeaderMap) {
    // Each option on its own, from the bytes: one malformed option spares none of the others.
    let nominated: Vec<HeaderName> = [header::CONNECTION, HeaderName::from_static("proxy-connection")]
        .iter()
        .flat_map(|name| headers.get_all(name).iter())
        .flat_map(|value| value.as_bytes().split(|b| *b == b','))
        .filter_map(|token| HeaderName::from_bytes(token.trim_ascii()).ok())
        .collect();
    for name in nominated {
        headers.remove(name);
    }
    for name in HOP {
        headers.remove(name);
    }
}

/// Whether a message's `Transfer-Encoding` is none, or `chunked` once and alone: hyper takes one layer of chunks off and
/// frames the message anew; any other coding, or a second layer, it would pass on unnamed, so such a message goes
/// nowhere.
fn chunks_alone(headers: &HeaderMap) -> bool {
    let mut codings = headers
        .get_all(header::TRANSFER_ENCODING)
        .iter()
        .flat_map(|value| value.as_bytes().split(|b| *b == b','))
        .map(<[u8]>::trim_ascii);
    match codings.next() {
        None => true,
        Some(first) => first.eq_ignore_ascii_case(b"chunked") && codings.next().is_none(),
    }
}

fn empty() -> Body {
    Empty::new().map_err(|never| match never {}).boxed()
}

/// What `serve` answers a request with, and why, for the log.
struct Exchange {
    /// The origin's connection, for the one request.
    sender: tokio::sync::Mutex<Option<hyper::client::conn::http1::SendRequest<Incoming>>>,
    /// The destination the proxy vetted, which the request must name.
    host: Host,
    port: u16,
    /// Why it did not go as asked, if it did not.
    refused: Mutex<Option<&'static str>>,
    /// Whether hyper read a request at all: one it refused itself (a length it cannot tell) never comes to `forward`.
    read: std::sync::atomic::AtomicBool,
}

impl Exchange {
    fn refuse(&self, status: StatusCode, why: &'static str) -> Response<Body> {
        *self.refused.lock().unwrap() = Some(why);
        let mut response = Response::new(empty());
        *response.status_mut() = status;
        response
    }

    async fn forward(&self, request: Request<Incoming>) -> Response<Body> {
        self.read.store(true, Ordering::Relaxed);
        // The request hyper read is the head the proxy read and vetted: never another destination.
        let named = request.uri().authority().and_then(|a| parse_authority(a.as_str()).ok());
        let http = request.uri().scheme_str().is_some_and(|s| s.eq_ignore_ascii_case("http"));
        if request.method() == Method::CONNECT
            || !http
            || named != Some((self.host.clone(), Some(self.port)))
                && named != (self.port == 80).then(|| (self.host.clone(), None))
        {
            return self.refuse(StatusCode::FORBIDDEN, "plain_http_other_destination");
        }
        let Some(mut sender) = self.sender.lock().await.take() else {
            return self.refuse(StatusCode::SERVICE_UNAVAILABLE, "plain_http_one_request");
        };
        let (mut parts, body) = request.into_parts();
        if !chunks_alone(&parts.headers) {
            return self.refuse(StatusCode::NOT_IMPLEMENTED, "plain_http_transfer_coding");
        }
        // Chunked, it goes on chunked, whatever its method: hyper would send a body of no stated length as none.
        let chunked = parts.headers.contains_key(header::TRANSFER_ENCODING);
        strip(&mut parts.headers);
        if chunked {
            parts.headers.insert(header::TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        }
        // Origin form: its path (`/` when it names none) and query.
        let target = parts.uri.path_and_query().map_or("/", |pq| pq.as_str());
        let target = if target.starts_with('/') { target.to_owned() } else { format!("/{target}") };
        parts.uri = target.parse().unwrap_or_default();
        let authority =
            if self.port == 80 { self.host.display() } else { format!("{}:{}", self.host.display(), self.port) };
        let Ok(authority) = HeaderValue::from_str(&authority) else {
            return self.refuse(StatusCode::BAD_REQUEST, "bad_authority");
        };
        parts.headers.insert(header::HOST, authority);
        parts.headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
        parts.version = Version::HTTP_11;
        if sender.ready().await.is_err() {
            return self.refuse(StatusCode::BAD_GATEWAY, "upstream_failed");
        }
        match sender.send_request(Request::from_parts(parts, body)).await {
            Ok(response)
                if response.status() == StatusCode::SWITCHING_PROTOCOLS || !chunks_alone(response.headers()) =>
            {
                self.refuse(StatusCode::BAD_GATEWAY, "bad_response")
            }
            Ok(response) => {
                let (mut parts, body) = response.into_parts();
                strip(&mut parts.headers);
                parts.version = Version::HTTP_11;
                Response::from_parts(parts, body.boxed())
            }
            Err(_) => self.refuse(StatusCode::BAD_GATEWAY, "bad_response"),
        }
    }
}

/// Serves the plain request whose head the proxy read (`head`, then `rest`) on `client`, through `upstream`, the
/// vetted connection to `host` and `port`: why it ended, and whether it went on (one refused here was answered here),
/// for the log, whose byte counts it fills in.
pub async fn serve<S: AsyncRead + AsyncWrite + Unpin + Send>(
    client: &mut S,
    head: Vec<u8>,
    rest: Vec<u8>,
    upstream: Boxed,
    (host, port): (Host, u16),
    idle: Duration,
    record: &mut Record,
) -> (&'static str, bool) {
    let activity = Activity::new();
    let (up, down) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
    let mut prefix = head;
    prefix.extend_from_slice(&rest);
    let client = Counted {
        inner: Rewind { prefix, at: 0, inner: client },
        activity: activity.clone(),
        read: up.clone(),
        written: down.clone(),
    };
    // What went to the origin: whether the request reached it at all, for the log.
    let sent = Arc::new(AtomicU64::new(0));
    let origin = Counted {
        inner: upstream,
        activity: activity.clone(),
        read: Arc::new(AtomicU64::new(0)),
        written: sent.clone(),
    };
    let handshake = hyper::client::conn::http1::Builder::new().max_buf_size(MAX_BUFFER).handshake(TokioIo::new(origin));
    let Ok((sender, connection)) = handshake.await else {
        return ("upstream_failed", false);
    };
    let exchange = Arc::new(Exchange {
        sender: tokio::sync::Mutex::new(Some(sender)),
        host,
        port,
        refused: Mutex::new(None),
        read: Default::default(),
    });
    let service = {
        let exchange = exchange.clone();
        hyper::service::service_fn(move |request| {
            let exchange = exchange.clone();
            async move { Ok::<_, std::convert::Infallible>(exchange.forward(request).await) }
        })
    };
    let served = hyper::server::conn::http1::Builder::new()
        .keep_alive(false)
        .half_close(true)
        .max_buf_size(MAX_BUFFER)
        .serve_connection(TokioIo::new(client), service);
    // The client's side decides: the origin's is driven while it is served (the response's body comes through it), and
    // goes with it, answered or refused before any request reached the origin.
    let both = async {
        tokio::pin!(served, connection);
        let mut origin_done = false;
        loop {
            tokio::select! {
                served = &mut served => return served,
                _ = &mut connection, if !origin_done => origin_done = true,
            }
        }
    };
    let reason = tokio::select! {
        served = both => if served.is_ok() { "closed" } else { "relay_error" },
        () = activity.idle(idle) => "idle_timeout",
    };
    record.bytes_up = up.load(Ordering::Relaxed);
    record.bytes_down = down.load(Ordering::Relaxed);
    // Gone through once any of it reached the origin, whatever came after; refused when none did.
    let reached = sent.load(Ordering::Relaxed) > 0;
    match *exchange.refused.lock().unwrap() {
        Some(why) => (why, reached),
        None if !exchange.read.load(Ordering::Relaxed) => ("plain_http_malformed", false),
        None => (reason, reached),
    }
}

/// When either side last moved a byte.
#[derive(Clone)]
struct Activity {
    epoch: Instant,
    last: Arc<AtomicU64>,
}

impl Activity {
    fn new() -> Self {
        Self { epoch: Instant::now(), last: Arc::new(AtomicU64::new(0)) }
    }

    fn touch(&self) {
        self.last.store(self.epoch.elapsed().as_millis() as u64, Ordering::Relaxed);
    }

    /// Ends once nothing moved for `idle`.
    async fn idle(&self, idle: Duration) {
        loop {
            let deadline = self.epoch + Duration::from_millis(self.last.load(Ordering::Relaxed)) + idle;
            if Instant::now() >= deadline {
                return;
            }
            sleep_until(deadline).await;
        }
    }
}

/// A stream that counts what moves through it and touches [`Activity`].
struct Counted<S> {
    inner: S,
    activity: Activity,
    read: Arc<AtomicU64>,
    written: Arc<AtomicU64>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        let before = buf.filled().len();
        let polled = Pin::new(&mut self.inner).poll_read(cx, buf);
        let n = buf.filled().len() - before;
        if n > 0 {
            self.read.fetch_add(n as u64, Ordering::Relaxed);
            self.activity.touch();
        }
        polled
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        let polled = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = polled
            && n > 0
        {
            self.written.fetch_add(n as u64, Ordering::Relaxed);
            self.activity.touch();
        }
        polled
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// The client's stream with what the proxy already read of it put back in front.
struct Rewind<'a, S> {
    prefix: Vec<u8>,
    at: usize,
    inner: &'a mut S,
}

impl<S: AsyncRead + Unpin> AsyncRead for Rewind<'_, S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        if self.at < self.prefix.len() {
            let n = buf.remaining().min(self.prefix.len() - self.at);
            let at = self.at;
            buf.put_slice(&self.prefix[at..at + n]);
            self.at += n;
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut *self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Rewind<'_, S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.inner).poll_shutdown(cx)
    }
}
