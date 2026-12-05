//! End-to-end tests: the proxy on 127.0.0.1:0 with an injected resolver and test upstreams.
//!
//! Destinations are public-looking addresses; only after the proxy has vetted one does the `cfg(test)` hook dial a
//! local test upstream in its place. Production code has no loopback exception.

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use egress::destination::{Allow, BenchFixture};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::time::timeout;

use crate::log::Sink;
use crate::resolve::{Resolution, Resolver};
use crate::server::{self, Config};

const PUBLIC: &str = "93.184.216.34";
const WAIT: Duration = Duration::from_secs(5);

struct MapResolver(HashMap<String, Vec<IpAddr>>);

impl Resolver for MapResolver {
    fn resolve<'a>(&'a self, name: &'a str, _port: u16) -> Resolution<'a> {
        let answer = self.0.get(name).cloned().ok_or_else(|| io::Error::from(io::ErrorKind::NotFound));
        Box::pin(async move { answer })
    }
}

struct Proxy {
    addr: SocketAddr,
    logs: Arc<Mutex<Vec<String>>>,
}

impl Proxy {
    async fn start(config: Config, answers: &[(&str, &[&str])]) -> Self {
        let resolver = MapResolver(
            answers
                .iter()
                .map(|(name, addrs)| (name.to_string(), addrs.iter().map(|a| a.parse().unwrap()).collect()))
                .collect(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let logs = Arc::new(Mutex::new(Vec::new()));
        let sink: Sink = {
            let logs = logs.clone();
            Arc::new(move |line: String| logs.lock().unwrap().push(line))
        };
        tokio::spawn(server::serve(listener, config, Arc::new(resolver), sink));
        Self { addr, logs }
    }

    /// Sends `request` and returns everything the proxy answers before closing.
    async fn exchange(&self, request: &[u8]) -> String {
        let mut stream = TcpStream::connect(self.addr).await.unwrap();
        stream.write_all(request).await.unwrap();
        let mut out = Vec::new();
        timeout(WAIT, stream.read_to_end(&mut out)).await.expect("proxy did not close").unwrap();
        String::from_utf8_lossy(&out).into_owned()
    }

    /// Opens a CONNECT tunnel and returns the stream after a 200 response head.
    async fn tunnel(&self, target: &str) -> TcpStream {
        let mut stream = TcpStream::connect(self.addr).await.unwrap();
        stream.write_all(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await.unwrap();
        let head = read_head(&mut stream).await;
        assert!(head.starts_with("HTTP/1.1 200 "), "{target}: {head}");
        stream
    }

    /// Waits for a log line containing `needle` and returns it.
    async fn log_line(&self, needle: &str) -> String {
        timeout(WAIT, async {
            loop {
                if let Some(line) = self.logs.lock().unwrap().iter().find(|l| l.contains(needle)) {
                    return line.clone();
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no log line with {needle}: {:?}", self.logs.lock().unwrap()))
    }
}

async fn read_head(stream: &mut TcpStream) -> String {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = timeout(WAIT, stream.read(&mut byte)).await.expect("no response head").unwrap();
        assert_eq!(n, 1, "closed after {:?}", String::from_utf8_lossy(&head));
        head.push(byte[0]);
    }
    String::from_utf8(head).unwrap()
}

fn status(response: &str) -> &str {
    response.split(' ').nth(1).unwrap_or("")
}

fn sock(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

/// A local upstream that runs `serve` on every connection it accepts, each on a task of its own.
async fn upstream<F: Future<Output = ()> + Send + 'static>(
    serve: impl Fn(TcpStream) -> F + Send + Sync + 'static,
) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            tokio::spawn(serve(listener.accept().await.unwrap().0));
        }
    });
    addr
}

/// Reads until EOF, then answers `echo:` and the bytes, then closes.
async fn echo(mut stream: TcpStream) {
    let mut data = Vec::new();
    stream.read_to_end(&mut data).await.unwrap();
    stream.write_all(b"echo:").await.unwrap();
    stream.write_all(&data).await.unwrap();
}

async fn echo_upstream() -> SocketAddr {
    upstream(echo).await
}

/// An upstream that only counts connections: a refused destination must never reach it.
async fn alarm_upstream() -> (SocketAddr, Arc<AtomicUsize>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    let addr = upstream(move |_| {
        counter.fetch_add(1, Ordering::SeqCst);
        async {}
    })
    .await;
    (addr, hits)
}

fn config_with(upstreams: Vec<(SocketAddr, SocketAddr)>) -> Config {
    fixture_config(None, upstreams)
}

/// A configuration with the bench fixture `fixture` (`name=ipv4`), if any, and these test upstreams.
fn fixture_config(fixture: Option<&str>, upstreams: Vec<(SocketAddr, SocketAddr)>) -> Config {
    let mut config = Config::new(256, fixture.map(|f| BenchFixture::parse(f).unwrap()));
    config.test_upstreams = upstreams;
    config
}

/// Sends `bytes` down `stream`, closes its write side, and returns everything that comes back.
async fn reply(mut stream: TcpStream, bytes: &[u8]) -> Vec<u8> {
    stream.write_all(bytes).await.unwrap();
    stream.shutdown().await.unwrap();
    let mut reply = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut reply)).await.unwrap().unwrap();
    reply
}

#[tokio::test]
async fn connect_tunnels_bytes_both_ways_with_half_close() {
    let echo = echo_upstream().await;
    let proxy = Proxy::start(config_with(vec![(sock("93.184.216.34:443"), echo)]), &[("public.test", &[PUBLIC])]).await;
    let mut stream = TcpStream::connect(proxy.addr).await.unwrap();
    // Bytes sent with the head must be relayed too.
    stream.write_all(b"CONNECT public.test:443 HTTP/1.1\r\nHost: public.test:443\r\n\r\nhel").await.unwrap();
    assert!(read_head(&mut stream).await.starts_with("HTTP/1.1 200 "));
    assert_eq!(reply(stream, b"lo").await, b"echo:hello");
    let line = proxy.log_line("\"result\":\"allowed\"").await;
    for field in [
        "\"method\":\"CONNECT\"",
        "\"host\":\"public.test\"",
        "\"port\":443",
        "\"resolved\":\"93.184.216.34\"",
        "\"reason\":\"closed\"",
        "\"bytes_up\":5",
        "\"bytes_down\":10",
        "\"client\":\"127.0.0.1:",
        "\"duration_ms\":",
        "\"ts\":\"",
    ] {
        assert!(line.contains(field), "{field} missing from {line}");
    }
}

#[tokio::test]
async fn a_destination_that_refuses_the_connection_gets_502() {
    // Nothing listens where the vetted address is dialed.
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let proxy = Proxy::start(config_with(vec![(sock("93.184.216.34:443"), dead)]), &[("public.test", &[PUBLIC])]).await;
    let response = proxy.exchange(b"CONNECT public.test:443 HTTP/1.1\r\nHost: public.test:443\r\n\r\n").await;
    assert_eq!(status(&response), "502", "{response}");
    proxy.log_line("\"reason\":\"connect_failed\"").await;
}

/// A local address that never answers: its listener's queue is full and never accepted, so the kernel drops every later
/// connection's SYN, as a silent firewall does. Its listener and queued connection live as long as it does.
struct Blackhole {
    addr: SocketAddr,
    _held: (TcpListener, Vec<TcpStream>),
}

impl Blackhole {
    async fn new() -> Self {
        let socket = TcpSocket::new_v4().unwrap();
        socket.bind(sock("127.0.0.1:0")).unwrap();
        let listener = socket.listen(0).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut queued = Vec::new();
        while let Ok(stream) = timeout(Duration::from_millis(200), TcpStream::connect(addr)).await {
            queued.push(stream.unwrap());
        }
        Self { addr, _held: (listener, queued) }
    }
}

#[tokio::test]
async fn an_address_that_never_answers_delays_the_next_one_only_briefly() {
    let hole = Blackhole::new().await;
    let echo = echo_upstream().await;
    let config = config_with(vec![(sock("93.184.216.34:443"), hole.addr), (sock("93.184.216.35:443"), echo)]);
    let proxy = Proxy::start(config, &[("public.test", &[PUBLIC, "93.184.216.35"])]).await;
    // Well within the connect timeout, which the first address alone would take.
    let stream = timeout(Duration::from_secs(2), proxy.tunnel("public.test:443")).await.expect("the second address");
    assert_eq!(reply(stream, b"hi").await, b"echo:hi");
    proxy.log_line("\"resolved\":\"93.184.216.35\"").await;
}

#[tokio::test]
async fn forbidden_destinations_are_refused_before_dialing() {
    let (alarm, hits) = alarm_upstream().await;
    let targets = [
        "127.0.0.1:443",
        "10.0.0.1:443",
        "172.16.5.4:443",
        "192.168.1.10:443",
        "100.64.0.1:443",
        "169.254.169.254:443",
        "0.0.0.0:443",
        "255.255.255.255:443",
        "224.0.0.1:443",
        "[::1]:443",
        "[::]:443",
        "[::ffff:127.0.0.1]:443",
        "[::ffff:10.1.2.3]:443",
        "[64:ff9b::7f00:1]:443",
        "[64:ff9b::a9fe:a9fe]:443",
        "[64:ff9b:1::a00:1]:443",
        "[2002:7f00:1::]:443",
        "[fe80::1]:443",
        "[fd00::1]:443",
        "[ff02::1]:443",
        "private.test:443",
        "rebind.test:443",
        "metadata.test:443",
        "loop6.test:443",
        "mapped.test:443",
    ];
    let mut upstreams: Vec<(SocketAddr, SocketAddr)> = Vec::new();
    for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.10", "169.254.169.254", "::1", "::ffff:127.0.0.1"] {
        let ip: IpAddr = ip.parse().unwrap();
        upstreams.push((SocketAddr::new(ip, 443), alarm));
    }
    let answers: &[(&str, &[&str])] = &[
        ("private.test", &["192.168.1.10"]),
        ("rebind.test", &["127.0.0.1"]),
        ("metadata.test", &["169.254.169.254"]),
        ("loop6.test", &["::1"]),
        ("mapped.test", &["::ffff:127.0.0.1"]),
    ];
    let proxy = Proxy::start(config_with(upstreams), answers).await;
    for target in targets {
        let response = proxy.exchange(format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n").as_bytes()).await;
        assert_eq!(status(&response), "403", "CONNECT {target}: {response}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a refused destination was dialed");
    let line = proxy.log_line("\"host\":\"rebind.test\"").await;
    assert!(line.contains("\"result\":\"refused\"") && line.contains("\"reason\":\"ipv4_loopback\""), "{line}");
    assert!(line.contains("\"resolved\":\"127.0.0.1\""), "{line}");
}

#[tokio::test]
async fn a_mixed_public_and_private_answer_is_refused() {
    let (alarm, hits) = alarm_upstream().await;
    let answers: &[(&str, &[&str])] = &[
        ("mixed.test", &[PUBLIC, "10.0.0.1"]),
        ("mixed-first.test", &["10.0.0.1", PUBLIC]),
        ("mixed-v6.test", &[PUBLIC, "::ffff:127.0.0.1"]),
        ("mixed-nat64.test", &[PUBLIC, "64:ff9b::a9fe:a9fe"]),
    ];
    let proxy = Proxy::start(config_with(vec![(sock("93.184.216.34:443"), alarm)]), answers).await;
    for name in ["mixed.test", "mixed-first.test", "mixed-v6.test", "mixed-nat64.test"] {
        let response = proxy.exchange(format!("CONNECT {name}:443 HTTP/1.1\r\n\r\n").as_bytes()).await;
        assert_eq!(status(&response), "403", "{name}: {response}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "the public answer was dialed");
}

#[tokio::test]
async fn every_port_but_443_is_refused() {
    let (alarm, hits) = alarm_upstream().await;
    let upstreams =
        vec![(sock("93.184.216.34:22"), alarm), (sock("93.184.216.34:80"), alarm), (sock("93.184.216.34:8080"), alarm)];
    let proxy = Proxy::start(config_with(upstreams), &[("public.test", &[PUBLIC])]).await;
    for request in [
        "CONNECT public.test:22 HTTP/1.1\r\n\r\n",
        "CONNECT 93.184.216.34:22 HTTP/1.1\r\n\r\n",
        "CONNECT public.test:80 HTTP/1.1\r\n\r\n",
        "CONNECT public.test:8080 HTTP/1.1\r\n\r\n",
    ] {
        let response = proxy.exchange(request.as_bytes()).await;
        assert_eq!(status(&response), "403", "{request:?}: {response}");
    }
    // Nothing goes unencrypted either: only a tunnel is ever made.
    let response = proxy.exchange(b"GET http://public.test/ HTTP/1.1\r\nHost: public.test\r\n\r\n").await;
    assert_eq!(status(&response), "405", "{response}");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    let line = proxy.log_line("\"port\":22").await;
    assert!(line.contains("\"reason\":\"port_not_allowed\""), "{line}");
}

/// An upstream that keeps what each connection sent until it closed, and answers `200 OK` once the head arrived.
async fn recording_upstream() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    let addr = upstream(move |mut stream: TcpStream| {
        let kept = kept.clone();
        async move {
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            while !data.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut chunk).await.unwrap();
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..n]);
            }
            stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok").await.unwrap();
            kept.lock().unwrap().push(String::from_utf8_lossy(&data).into_owned());
        }
    })
    .await;
    (addr, seen)
}

#[tokio::test]
async fn the_allowlist_admits_its_private_destinations_plain_http_included() {
    let (origin, seen) = recording_upstream().await;
    let (alarm, hits) = alarm_upstream().await;
    let upstreams = vec![
        (sock("192.168.1.10:80"), origin),
        (sock("192.168.1.10:443"), origin),
        (sock("10.1.2.3:8080"), origin),
        (sock("192.168.2.10:80"), alarm),
        (sock("93.184.216.34:80"), alarm),
        (sock("127.0.0.1:80"), alarm),
    ];
    let mut config = config_with(upstreams);
    config.allow = Allow::parse("192.168.1.0/24:80,443 *.lan:8080").unwrap();
    let answers: &[(&str, &[&str])] = &[
        ("public.test", &[PUBLIC]),
        ("app.lan", &["10.1.2.3"]),
        ("rebound.lan", &["10.1.2.3", "127.0.0.1"]),
        ("other.test", &["192.168.2.10"]),
    ];
    let proxy = Proxy::start(config, answers).await;
    // A plain request goes to the origin in origin form, with its own Host and its connection closed after it.
    let response = proxy
        .exchange(
            b"GET http://192.168.1.10/a/b?c=1#frag HTTP/1.1\r\nHost: elsewhere.test\r\nProxy-Connection: keep-alive\r\n\
              Proxy-Authorization: Basic eDp5\r\nKeep-Alive: 5\r\nAccept: */*\r\n\r\n",
        )
        .await;
    assert!(response.starts_with("HTTP/1.1 200 OK") && response.ends_with("ok"), "{response}");
    let sent = message(&seen.lock().unwrap().pop().unwrap());
    assert_eq!(sent.0, "GET /a/b?c=1 HTTP/1.1");
    assert_eq!(sent.1, lines(&["accept: */*", "host: 192.168.1.10", "connection: close"]));
    let response = proxy.exchange(b"POST http://app.lan:8080?q HTTP/1.1\r\nContent-Length: 4\r\n\r\nbody").await;
    assert!(response.starts_with("HTTP/1.1 200 OK"), "{response}");
    let sent = message(&seen.lock().unwrap().pop().unwrap());
    assert_eq!(sent.0, "POST /?q HTTP/1.1");
    assert!(sent.1.contains("host: app.lan:8080") && sent.1.contains("content-length: 4"), "{sent:?}");
    // A tunnel to a private address the allowlist names.
    let stream = proxy.tunnel("192.168.1.10:443").await;
    drop(stream);
    // What it does not name stays refused: another network, a port, a public address in plain HTTP, a rebinding name.
    for request in [
        "GET http://192.168.2.10/ HTTP/1.1\r\n\r\n",
        "GET http://other.test/ HTTP/1.1\r\n\r\n",
        "GET http://public.test/ HTTP/1.1\r\n\r\n",
        "GET http://rebound.lan:8080/ HTTP/1.1\r\n\r\n",
        "GET http://127.0.0.1/ HTTP/1.1\r\n\r\n",
        "CONNECT 192.168.1.10:22 HTTP/1.1\r\n\r\n",
        "CONNECT app.lan:443 HTTP/1.1\r\n\r\n",
    ] {
        let response = proxy.exchange(request.as_bytes()).await;
        assert_eq!(status(&response), "403", "{request:?}: {response}");
    }
    assert!(proxy.log_line("plain_http_not_allowed").await.contains("\"method\":\"GET\""));
    // Only an absolute http:// target is a plain request.
    for request in ["GET https://192.168.1.10/ HTTP/1.1\r\n\r\n", "GET /a HTTP/1.1\r\nHost: 192.168.1.10\r\n\r\n"] {
        assert_eq!(status(&proxy.exchange(request.as_bytes()).await), "405", "{request:?}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

/// A message's first line, its header lines lower-cased, and what follows them.
fn message(text: &str) -> (String, std::collections::BTreeSet<String>, String) {
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text, ""));
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or_default().to_owned();
    (first, lines.map(str::to_ascii_lowercase).collect(), body.to_owned())
}

fn lines(list: &[&str]) -> std::collections::BTreeSet<String> {
    list.iter().map(|l| l.to_string()).collect()
}

/// An origin that reads what arrives within a moment (a request, and a second if one came), keeps it, answers with a
/// keep-alive response after an informational one, and keeps its connection open for more.
async fn keep_alive_origin() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let kept = seen.clone();
    let addr = upstream(move |mut stream: TcpStream| {
        let kept = kept.clone();
        async move {
            let mut data = Vec::new();
            let mut chunk = [0u8; 4096];
            // Everything that arrives within a moment: a second request would be in it.
            while let Ok(Ok(n)) = timeout(Duration::from_millis(300), stream.read(&mut chunk)).await {
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&chunk[..n]);
            }
            kept.lock().unwrap().push(String::from_utf8_lossy(&data).into_owned());
            let _ = stream
                .write_all(b"HTTP/1.1 103 Early Hints\r\nLink: </a.css>\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: keep-alive\r\nKeep-Alive: timeout=60\r\n\r\nok")
                .await;
            // Open for more, as a keep-alive origin is.
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    })
    .await;
    (addr, seen)
}

#[tokio::test]
async fn a_plain_request_is_one_request_and_one_response_on_a_connection_of_its_own() {
    let (origin, seen) = keep_alive_origin().await;
    let (alarm, hits) = alarm_upstream().await;
    let mut config = config_with(vec![(sock("192.168.1.10:80"), origin), (sock("192.168.1.11:80"), alarm)]);
    config.allow = Allow::parse("192.168.1.0/24:80").unwrap();
    let proxy = Proxy::start(config, &[]).await;
    // A second request sent behind the first goes nowhere, and the response says the connection closes.
    let mut stream = TcpStream::connect(proxy.addr).await.unwrap();
    stream
        .write_all(
            b"POST http://192.168.1.10/form HTTP/1.1\r\nContent-Length: 3\r\nConnection: keep-alive, X-Hop\r\nX-Hop: 1\r\nExpect: 100-continue\r\n\r\n\
              abcGET http://192.168.1.11/ HTTP/1.1\r\nHost: 192.168.1.11\r\n\r\n",
        )
        .await
        .unwrap();
    let mut response = Vec::new();
    let mut chunk = [0u8; 4096];
    while !response.ends_with(b"ok") {
        let n = timeout(WAIT, stream.read(&mut chunk)).await.expect("a response").unwrap();
        assert!(n > 0, "closed before the body: {:?}", String::from_utf8_lossy(&response));
        response.extend_from_slice(&chunk[..n]);
    }
    // The client that asked to continue was told to; the origin's informational answer is hyper's to drop.
    let response = String::from_utf8(response).unwrap();
    let (before, final_response) = response.split_once("HTTP/1.1 200 OK").expect("the final response");
    assert_eq!(before, "HTTP/1.1 100 Continue\r\n\r\n");
    let (_, headers, body) = message(&format!("HTTP/1.1 200 OK{final_response}"));
    assert!(headers.contains("content-length: 2") && headers.contains("connection: close"), "{headers:?}");
    assert!(!headers.iter().any(|h| h.contains("keep-alive")), "{headers:?}");
    assert_eq!(body, "ok");
    // Its answer whole, the proxy closes the connection, though the origin keeps its own open.
    let mut after = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut after)).await.expect("closed after the answer").unwrap();
    assert!(after.is_empty(), "nothing past the body: {after:?}");
    let line = proxy.log_line("\"method\":\"POST\"").await;
    assert!(line.contains("\"reason\":\"closed\""), "{line}");
    let sent = message(&seen.lock().unwrap().pop().unwrap());
    assert_eq!(sent.0, "POST /form HTTP/1.1");
    assert_eq!(sent.1, lines(&["content-length: 3", "host: 192.168.1.10", "connection: close"]));
    assert_eq!(
        sent.2, "abc",
        "exactly its body: neither its Expect, the header its Connection names, nor the next request"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0);
    // A request whose length cannot be told is refused; a chunked one goes on chunked.
    for request in [
        "POST http://192.168.1.10/ HTTP/1.1\r\nContent-Length: 3\r\nContent-Length: 4\r\n\r\nabcd",
        "POST http://192.168.1.10/ HTTP/1.1\r\nContent-Length: 3, 4\r\n\r\nabcd",
        "POST http://192.168.1.10/ HTTP/1.1\r\nContent-Length: +3\r\n\r\nabc",
    ] {
        assert_eq!(status(&proxy.exchange(request.as_bytes()).await), "400", "{request:?}");
    }
    let line = proxy.log_line("plain_http_malformed").await;
    assert!(line.contains("\"result\":\"refused\""), "hyper's own refusal, logged as one: {line}");
    let mut stream = TcpStream::connect(proxy.addr).await.unwrap();
    stream
        .write_all(b"POST http://192.168.1.10/c HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    while !answer.ends_with(b"ok") {
        let n = timeout(WAIT, stream.read(&mut chunk)).await.expect("an answer").unwrap();
        assert!(n > 0, "closed: {:?}", String::from_utf8_lossy(&answer));
        answer.extend_from_slice(&chunk[..n]);
    }
    let sent = message(&seen.lock().unwrap().pop().unwrap());
    assert_eq!((sent.0.as_str(), sent.2.as_str()), ("POST /c HTTP/1.1", "3\r\nabc\r\n0\r\n\r\n"), "{sent:?}");
    // A transfer coding hyper would pass on unnamed goes nowhere.
    for coded in ["gzip, chunked", "chunked, chunked"] {
        let request = format!("POST http://192.168.1.10/z HTTP/1.1\r\nTransfer-Encoding: {coded}\r\n\r\n0\r\n\r\n");
        assert_eq!(status(&proxy.exchange(request.as_bytes()).await), "501", "{coded}");
    }
    let line = proxy.log_line("plain_http_transfer_coding").await;
    assert!(line.contains("\"result\":\"refused\""), "answered there, and logged as refused: {line}");
    // A client that waits to be told to continue is told, then sends its body.
    let mut stream = TcpStream::connect(proxy.addr).await.unwrap();
    stream
        .write_all(b"PUT http://192.168.1.10/w HTTP/1.1\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n")
        .await
        .unwrap();
    assert_eq!(read_head(&mut stream).await, "HTTP/1.1 100 Continue\r\n\r\n");
    stream.write_all(b"hi").await.unwrap();
    // It stops sending, and still gets the whole answer.
    stream.shutdown().await.unwrap();
    let mut answer = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut answer)).await.expect("the answer, then the close").unwrap();
    assert!(
        answer.starts_with(b"HTTP/1.1 200 OK") && answer.ends_with(b"ok"),
        "{:?}",
        String::from_utf8_lossy(&answer)
    );
    assert_eq!(message(&seen.lock().unwrap().pop().unwrap()).2, "hi");
    assert!(sent.1.contains("transfer-encoding: chunked"), "{sent:?}");
}

#[tokio::test]
async fn the_bench_fixture_stays_an_https_tunnel_whatever_the_allowlist_admits() {
    let (alarm, hits) = alarm_upstream().await;
    let mut config = fixture_config(Some("fixture.bench=10.250.250.10"), vec![(sock("10.250.250.10:80"), alarm)]);
    config.allow = Allow::parse("192.168.1.0/24:80").unwrap();
    let proxy = Proxy::start(config, &[]).await;
    for request in ["CONNECT fixture.bench:80 HTTP/1.1\r\n\r\n", "GET http://fixture.bench/ HTTP/1.1\r\n\r\n"] {
        assert_eq!(status(&proxy.exchange(request.as_bytes()).await), "403", "{request:?}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn oversized_and_malformed_heads_are_refused() {
    let proxy = Proxy::start(config_with(Vec::new()), &[("public.test", &[PUBLIC])]).await;
    let oversized = format!("GET http://public.test/ HTTP/1.1\r\nX-Pad: {}\r\n\r\n", "a".repeat(17 * 1024));
    assert_eq!(status(&proxy.exchange(oversized.as_bytes()).await), "431");
    let endless = "a".repeat(20 * 1024);
    assert_eq!(status(&proxy.exchange(endless.as_bytes()).await), "431");
    let many: String = (0..200).map(|i| format!("X-{i}: 1\r\n")).collect();
    let many = format!("GET http://public.test/ HTTP/1.1\r\n{many}\r\n");
    assert_eq!(status(&proxy.exchange(many.as_bytes()).await), "431");
    for (request, expected) in [
        ("GET /relative HTTP/1.1\r\nHost: public.test\r\n\r\n", "405"),
        ("CONNECT public.test HTTP/1.1\r\n\r\n", "400"),
        ("CONNECT public.test:443 HTTP/2.0\r\n\r\n", "400"),
        ("TRACE http://public.test/ HTTP/1.1\r\n\r\n", "405"),
        ("\x16\x03\x01\x02\x00\x01\x00\x01\x03\x03\r\n\r\n", "400"),
    ] {
        let response = proxy.exchange(request.as_bytes()).await;
        assert_eq!(status(&response), expected, "{request:?}: {response}");
    }
}

#[tokio::test]
async fn a_slow_head_times_out() {
    let mut config = config_with(Vec::new());
    config.head_timeout = Duration::from_millis(200);
    let proxy = Proxy::start(config, &[]).await;
    assert_eq!(status(&proxy.exchange(b"CONNECT public.test:443 HTTP/1.1\r\n").await), "408");
}

#[tokio::test]
async fn an_idle_tunnel_is_closed() {
    let echo = echo_upstream().await;
    let mut config = config_with(vec![(sock("93.184.216.34:443"), echo)]);
    config.idle_timeout = Duration::from_millis(200);
    let proxy = Proxy::start(config, &[("public.test", &[PUBLIC])]).await;
    let mut stream = proxy.tunnel("public.test:443").await;
    let mut rest = Vec::new();
    timeout(WAIT, stream.read_to_end(&mut rest)).await.expect("idle tunnel stayed open").unwrap();
    let line = proxy.log_line("\"reason\":\"idle_timeout\"").await;
    assert!(line.contains("\"result\":\"allowed\""), "{line}");
}

#[tokio::test]
async fn the_bench_fixture_admits_only_its_exact_name_and_address() {
    let echo = echo_upstream().await;
    let (alarm, hits) = alarm_upstream().await;
    let config = fixture_config(
        Some("Fixture.Bench=10.20.0.5"),
        vec![(sock("10.20.0.5:443"), echo), (sock("1.1.1.1:443"), alarm)],
    );
    let answers: &[(&str, &[&str])] = &[
        // DNS for the fixture name is never consulted.
        ("fixture.bench", &["1.1.1.1"]),
        ("alias.test", &["10.20.0.5"]),
        ("alias-mixed.test", &[PUBLIC, "10.20.0.5"]),
        ("alias-mapped.test", &["::ffff:10.20.0.5"]),
        ("sub.fixture.bench", &["10.20.0.5"]),
    ];
    let proxy = Proxy::start(config, answers).await;
    assert_eq!(reply(proxy.tunnel("fixture.bench:443").await, b"ping").await, b"echo:ping");
    proxy.tunnel("FIXTURE.bench.:443").await;
    for target in [
        "alias.test:443",
        "alias-mixed.test:443",
        "alias-mapped.test:443",
        "10.20.0.5:443",
        "[::ffff:10.20.0.5]:443",
        "fixture.bench:22",
        "10.20.0.6:443",
        "sub.fixture.bench:443",
    ] {
        let response = proxy.exchange(format!("CONNECT {target} HTTP/1.1\r\n\r\n").as_bytes()).await;
        assert_eq!(status(&response), "403", "{target}: {response}");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "DNS was consulted for the fixture name");
    let line = proxy.log_line("\"host\":\"alias.test\"").await;
    assert!(line.contains("\"reason\":\"bench_fixture_address\""), "{line}");

    // A public fixture address is equally exclusive to its name.
    let (alarm, hits) = alarm_upstream().await;
    let config = fixture_config(Some("pub.bench=8.8.4.4"), vec![(sock("8.8.4.4:443"), alarm)]);
    let proxy = Proxy::start(config, &[("other.test", &["8.8.4.4"])]).await;
    let response = proxy.exchange(b"CONNECT other.test:443 HTTP/1.1\r\n\r\n").await;
    assert_eq!(status(&response), "403", "{response}");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn fixture_only_sends_every_destination_to_the_fixture_and_never_resolves() {
    let echo = echo_upstream().await;
    let (alarm, hits) = alarm_upstream().await;
    // Any real answer for these names would reach the alarm: the walled garden must never look them up or dial out.
    let mut config =
        fixture_config(Some("home.play=10.20.0.5"), vec![(sock("10.20.0.5:443"), echo), (sock("1.1.1.1:443"), alarm)]);
    config.fixture_only = true;
    let answers: &[(&str, &[&str])] = &[("example.com", &["1.1.1.1"]), ("upload.play", &["1.1.1.1"])];
    let proxy = Proxy::start(config, answers).await;
    for target in ["home.play:443", "upload.play:443", "example.com:443", "1.1.1.1:443", "[2606:4700::1]:443"] {
        assert_eq!(reply(proxy.tunnel(target).await, b"ping").await, b"echo:ping", "{target}");
    }
    let response = proxy.exchange(b"CONNECT example.com:22 HTTP/1.1\r\n\r\n").await;
    assert_eq!(status(&response), "403", "the port rule still holds: {response}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a destination left the walled garden");
}

#[tokio::test]
async fn the_tunnel_limit_returns_503() {
    let echo = echo_upstream().await;
    let mut config = config_with(vec![(sock("93.184.216.34:443"), echo)]);
    config.max_tunnels = 2;
    let proxy = Proxy::start(config, &[("public.test", &[PUBLIC])]).await;
    let mut first = proxy.tunnel("public.test:443").await;
    let _second = proxy.tunnel("public.test:443").await;
    let mut excess = TcpStream::connect(proxy.addr).await.unwrap();
    let mut out = Vec::new();
    timeout(WAIT, excess.read_to_end(&mut out)).await.unwrap().unwrap();
    assert_eq!(status(&String::from_utf8_lossy(&out)), "503");
    proxy.log_line("\"reason\":\"tunnel_limit\"").await;

    // Closing a tunnel frees its slot.
    first.shutdown().await.unwrap();
    first.read_to_end(&mut Vec::new()).await.unwrap();
    drop(first);
    timeout(WAIT, async {
        loop {
            let mut stream = TcpStream::connect(proxy.addr).await.unwrap();
            stream.write_all(b"CONNECT public.test:443 HTTP/1.1\r\n\r\n").await.unwrap();
            let mut buf = [0u8; 12];
            if stream.read_exact(&mut buf).await.is_ok() && &buf == b"HTTP/1.1 200" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the freed slot was not reused");
}

#[tokio::test]
async fn the_unix_listener_serves_only_its_client_uid() {
    let dir = std::env::temp_dir().join(format!("proxy-unix-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let me = rustix::process::getuid().as_raw();
    for (uid, served) in [(me, true), (me.wrapping_add(1), false)] {
        let path = dir.join(format!("p{uid}.sock"));
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let resolver = MapResolver(Default::default());
        tokio::spawn(server::serve_unix(listener, uid, Config::new(4, None), Arc::new(resolver), Arc::new(|_| {})));
        let mut stream = tokio::net::UnixStream::connect(&path).await.unwrap();
        stream.write_all(b"CONNECT 127.0.0.1:443 HTTP/1.1\r\nHost: 127.0.0.1:443\r\n\r\n").await.unwrap();
        let mut response = Vec::new();
        let _ = timeout(WAIT, stream.read_to_end(&mut response)).await;
        let response = String::from_utf8_lossy(&response);
        if served {
            assert!(response.starts_with("HTTP/1.1 403"), "the policy answers its client: {response:?}");
        } else {
            assert!(response.is_empty(), "another uid gets no answer: {response:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An HTTP upstream that answers each `CONNECT` with 200 and then echoes, keeping what it was asked for.
async fn connect_upstream() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = asked.clone();
    let addr = upstream(move |mut stream| {
        let seen = seen.clone();
        async move {
            let head = read_head(&mut stream).await;
            seen.lock().unwrap().push(head.lines().next().unwrap_or_default().to_owned());
            stream.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
            echo(stream).await;
        }
    })
    .await;
    (addr, asked)
}

#[tokio::test]
async fn the_upstream_line_is_taken_as_it_arrives_and_one_past_4096_bytes_is_not() {
    let upstream = egress::Upstream::parse_url("http://proxy.example.net:8080").unwrap();
    let line = serde_json::to_string(&upstream).unwrap();
    // The controller's end stays open after the line.
    let (mut controller, input) = tokio::io::duplex(8192);
    controller.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    assert_eq!(crate::read_upstream(input).await.unwrap().upstream(), &upstream);
    // Padded with the spaces JSON allows: 4096 bytes with its line feed, then one more.
    let padded = |length: usize| format!("{line}{}\n", " ".repeat(length - 1 - line.len()));
    assert!(crate::read_upstream(padded(4096).as_bytes()).await.is_ok());
    let refused = crate::read_upstream(padded(4097).as_bytes()).await.err();
    assert_eq!(refused.as_deref(), Some("not one line of at most 4096 bytes"));
}

fn config_through(upstream: SocketAddr, direct: Vec<(SocketAddr, SocketAddr)>, fixture: Option<&str>) -> Config {
    let url = format!("http://{upstream}");
    let dialer = crate::upstream::Dialer::new(egress::Upstream::parse_url(&url).unwrap()).unwrap();
    let mut config = fixture_config(fixture, direct);
    config.upstream = Some(Arc::new(dialer));
    config
}

#[tokio::test]
async fn with_an_upstream_every_connection_goes_through_it_by_the_vetted_address() {
    let (upstream, asked) = connect_upstream().await;
    // A direct path exists for the vetted address, and must not be taken.
    let (alarm, hits) = alarm_upstream().await;
    let config = config_through(upstream, vec![(sock("93.184.216.34:443"), alarm)], Some("fixture.bench=10.20.0.5"));
    let proxy = Proxy::start(config, &[("public.test", &[PUBLIC])]).await;
    assert_eq!(reply(proxy.tunnel("public.test:443").await, b"hi").await, b"echo:hi");
    // The bench fixture goes to the upstream by name.
    drop(proxy.tunnel("fixture.bench:443").await);
    proxy.log_line("\"host\":\"fixture.bench\"").await;
    assert_eq!(
        asked.lock().unwrap().clone(),
        ["CONNECT 93.184.216.34:443 HTTP/1.1", "CONNECT fixture.bench:443 HTTP/1.1"]
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a connection left directly");
}

#[tokio::test]
async fn with_an_upstream_that_fails_nothing_leaves_directly() {
    // Nothing listens at the upstream's address.
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
    let (alarm, hits) = alarm_upstream().await;
    let config = config_through(dead, vec![(sock("93.184.216.34:443"), alarm)], None);
    let proxy = Proxy::start(config, &[("public.test", &[PUBLIC]), ("private.test", &["10.0.0.7"])]).await;
    let response = proxy.exchange(b"CONNECT public.test:443 HTTP/1.1\r\nHost: public.test:443\r\n\r\n").await;
    assert_eq!(status(&response), "502", "{response}");
    proxy.log_line("\"reason\":\"upstream_failed\"").await;
    // Private answers are refused before the upstream is even asked.
    let response = proxy.exchange(b"CONNECT private.test:443 HTTP/1.1\r\nHost: private.test:443\r\n\r\n").await;
    assert_eq!(status(&response), "403", "{response}");
    assert_eq!(hits.load(Ordering::SeqCst), 0, "a connection left directly");
}
