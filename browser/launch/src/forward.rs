//! The launcher's two forwarders, which decide nothing and carry each connection unchanged through the same bounded
//! accept loop and two-way copy (`serve_each`, `both_ways`):
//! - the proxy forwarder: the browser has no network (its own namespace's link reaches nothing), so Chromium speaks to
//!   its proxy at a loopback address and each connection goes to the proxy's Unix socket, which vets every request.
//!   Connections are bounded to what the descriptor limit leaves room for, and what comes from the network waits at the
//!   downloads' gate (see `gate`);
//! - the CDP socket, in a session started with CDP: the relay's connections go to Chrome's DevTools on loopback, at
//!   most 32 at once, without the gate;
//! - the DevTools endpoint, in DevTools mode: the agent's driver's connections, from the browser container's own
//!   namespace, go to Chrome's DevTools in Chrome's, the same way (see `bind_devtools`).

use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use rustix::process::{Resource, getrlimit};

use crate::gate::Gate;

const MAX_CONNECTIONS: usize = 256;
/// What one connection holds: the client's socket and the proxy's.
const DESCRIPTORS_PER_CONNECTION: u64 = 2;
/// Descriptors left for the rest of the launcher: its files, downloads, uploads, Wayland, and D-Bus.
const RESERVED_DESCRIPTORS: u64 = 256;
/// The fewest connections Chromium needs: it opens up to 32 to one proxy.
const MIN_CONNECTIONS: usize = 32;
/// How long accepting pauses after it failed (out of descriptors, say), instead of failing again at once.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);

/// The connections the soft descriptor limit leaves room for, at most `MAX_CONNECTIONS`; `None` when that is fewer
/// than Chromium needs.
fn connection_cap(soft_limit: Option<u64>) -> Option<usize> {
    let room = soft_limit.map_or(u64::MAX, |n| n.saturating_sub(RESERVED_DESCRIPTORS) / DESCRIPTORS_PER_CONNECTION);
    let cap = usize::try_from(room).unwrap_or(usize::MAX).min(MAX_CONNECTIONS);
    (cap >= MIN_CONNECTIONS).then_some(cap)
}

fn copy(mut from: impl Read, mut to: impl Write, gate: Option<&Gate>) {
    let mut buf = [0u8; 16 * 1024];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Some(gate) = gate {
                    gate.admit(n as u64);
                }
                if to.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
        }
    }
}

/// Holds one of the bounded connection slots and gives it back when dropped, so a slot returns even when the
/// connection's threads never start or one of them unwinds; a lost slot would never come back.
struct Slot(Arc<AtomicUsize>);

impl Slot {
    fn take(live: &Arc<AtomicUsize>, max: usize) -> Option<Self> {
        if live.fetch_add(1, Ordering::Relaxed) >= max {
            live.fetch_sub(1, Ordering::Relaxed);
            return None;
        }
        Some(Self(live.clone()))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A socket whose writing half closes on its own, so the other side reads its end while answering still flows.
trait HalfClose {
    fn close(&self, how: Shutdown);
}

impl HalfClose for TcpStream {
    fn close(&self, how: Shutdown) {
        let _ = self.shutdown(how);
    }
}

impl HalfClose for UnixStream {
    fn close(&self, how: Shutdown) {
        let _ = self.shutdown(how);
    }
}

/// What of a carried connection ends once `far` stops sending.
#[derive(Clone, Copy)]
enum Ends {
    /// The writing toward `near` alone: `near` may still send, as a proxied request after its peer's half-close.
    Half,
    /// All of it, `near`'s reading included: DevTools that closed (Chrome exited) takes nothing more, and a client that
    /// keeps its side open (the driver's pooled connection to a Chrome that closed) would otherwise hold the
    /// connection's slot for good.
    Whole,
}

/// Carries a connection between `near` and `far` until both directions end, each on its own thread over the same two
/// sockets; what comes back from `far` waits at `gate`, if any.
fn both_ways<N, F>(near: &N, far: &F, gate: Option<&Gate>, ends: Ends)
where
    N: HalfClose + Sync,
    F: HalfClose + Sync,
    for<'a> &'a N: Read + Write,
    for<'a> &'a F: Read + Write,
{
    std::thread::scope(|scope| {
        let up = std::thread::Builder::new().stack_size(64 * 1024).spawn_scoped(scope, || {
            copy(near, far, None);
            far.close(Shutdown::Write);
        });
        // Without the second thread the connection cannot be carried; dropping both ends after the scope closes it.
        if up.is_ok() {
            copy(far, near, gate);
            near.close(match ends {
                Ends::Half => Shutdown::Write,
                Ends::Whole => Shutdown::Both,
            });
        }
    });
}

/// Accepts with `accept` on its own thread named `name`, until the process ends, and serves each connection on a thread
/// of its own, at most `max` at once; past that, a connection is closed at once.
fn serve_each<S: Send + 'static>(
    name: &str,
    max: usize,
    mut accept: impl FnMut() -> std::io::Result<S> + Send + 'static,
    serve: impl Fn(S) + Clone + Send + 'static,
) -> std::io::Result<()> {
    std::thread::Builder::new().name(name.into()).spawn(move || {
        let live = Arc::new(AtomicUsize::new(0));
        loop {
            let Ok(stream) = accept() else {
                std::thread::sleep(ACCEPT_BACKOFF);
                continue;
            };
            let Some(slot) = Slot::take(&live, max) else { continue };
            let serve = serve.clone();
            // A thread that fails to start drops its closure, and with it the slot.
            let _ = std::thread::Builder::new().stack_size(64 * 1024).spawn(move || {
                let _slot = slot;
                serve(stream);
            });
        }
    })?;
    Ok(())
}

/// Carries one connection to the proxy's socket.
fn serve(client: TcpStream, socket: &str, gate: &Gate) {
    // Each read from the proxy is written on at once: under Nagle, a write after a small one would wait for its ACK,
    // which Chromium's delayed ACK holds back up to 40 ms. The proxy's side is a Unix socket, which has no such delay.
    let _ = client.set_nodelay(true);
    let Ok(upstream) = UnixStream::connect(socket) else { return };
    both_ways(&client, &upstream, Some(gate), Ends::Half);
}

/// Serves `listen` until the process ends, on its own thread.
pub fn start(listen: &str, socket: &str, gate: Arc<Gate>) -> std::io::Result<()> {
    let soft_limit = getrlimit(Resource::Nofile).current;
    let max = connection_cap(soft_limit).ok_or_else(|| {
        std::io::Error::other(format!("the descriptor limit {soft_limit:?} leaves too few for the proxy's connections"))
    })?;
    let listener = TcpListener::bind(listen)?;
    let socket: Arc<str> = socket.into();
    serve_each(
        "proxy-forward",
        max,
        move || listener.accept().map(|(client, _)| client),
        move |client| serve(client, &socket, &gate),
    )
}

/// Chrome's DevTools, in DevTools mode: the port `--remote-debugging-port` listens on, on loopback, and the driver's
/// endpoint's.
const DEVTOOLS_PORT: u16 = 9222;
/// CDP connections at once, as the relay bounds them.
const MAX_CDP_CONNECTIONS: usize = 32;

/// How long a CDP connection waits for Chrome's DevTools to listen: DevTools may still be starting when the session is
/// listed, and a saved session's starts only once its profile is restored, so a script that attaches at once waits
/// rather than fails.
const DEVTOOLS_WITHIN: Duration = Duration::from_secs(30);

/// Chrome's DevTools on its loopback, waited for up to `DEVTOOLS_WITHIN`; `None`, said on `client`'s behalf, if it never
/// answered.
fn devtools(client: &str) -> Option<TcpStream> {
    let address = std::net::SocketAddr::from(([127, 0, 0, 1], DEVTOOLS_PORT));
    let deadline = std::time::Instant::now() + DEVTOOLS_WITHIN;
    loop {
        // Each attempt bounded by what is left, so a Chrome that stalls its accepts cannot hold the slot past the wait.
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match TcpStream::connect_timeout(&address, left.max(Duration::from_millis(1))) {
            Ok(devtools) => {
                let _ = devtools.set_nodelay(true);
                return Some(devtools);
            }
            Err(_) if deadline > std::time::Instant::now() + Duration::from_millis(200) => {
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => {
                eprintln!("browser-launch: {client}: Chrome's DevTools did not answer: {e}");
                return None;
            }
        }
    }
}

/// Carries one CDP connection from the relay to Chrome's DevTools, unchanged.
fn serve_cdp(relay: UnixStream) {
    if let Some(devtools) = devtools("CDP") {
        both_ways(&relay, &devtools, None, Ends::Whole);
    }
}

/// The endpoint the agent's driver reaches Chrome's DevTools at in DevTools mode: 127.0.0.1 at DevTools' own port, in
/// the browser container's namespace, which the agent shares. The launcher binds it there before it moves itself and
/// Chrome into their own namespace, whose link makes Chrome read online (see netns), and carries each connection to
/// Chrome's DevTools in that namespace unchanged. Chrome inherits it too (main.rs), and only holds it: the driver takes
/// an endpoint only from a listening socket Chrome's processes hold, and this one is the only listener at that port the
/// agent can see.
pub fn bind_devtools() -> std::io::Result<TcpListener> {
    TcpListener::bind(std::net::SocketAddr::from(([127, 0, 0, 1], DEVTOOLS_PORT)))
}

/// Serves the DevTools endpoint until the process ends, on its own thread, at most 32 connections at once.
pub fn start_devtools(endpoint: TcpListener) -> std::io::Result<()> {
    serve_each(
        "devtools-forward",
        MAX_CDP_CONNECTIONS,
        move || endpoint.accept().map(|(client, _)| client),
        |client: TcpStream| {
            let _ = client.set_nodelay(true);
            if let Some(devtools) = devtools("DevTools endpoint") {
                both_ways(&client, &devtools, None, Ends::Whole);
            }
        },
    )
}

/// Binds the session's CDP socket at `path`: mode 0660 in its directory's group, which only the relay and the browser's
/// own uid hold, so only they may connect (the volume's directory is the browser's, mode 0750). Bound in the container's
/// own user namespace, before the launcher leaves it, since the group is not mapped in the launcher's (see netns).
pub fn bind_cdp(path: &str) -> std::io::Result<std::os::unix::net::UnixListener> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let _ = std::fs::remove_file(path);
    let listener = std::os::unix::net::UnixListener::bind(path)?;
    let parent = std::path::Path::new(path).parent().unwrap_or(std::path::Path::new("/"));
    std::os::unix::fs::chown(path, None, Some(std::fs::metadata(parent)?.gid()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o660))?;
    Ok(listener)
}

/// Serves the session's CDP socket until the process ends, on its own thread.
pub fn start_cdp(listener: std::os::unix::net::UnixListener) -> std::io::Result<()> {
    serve_each("cdp-forward", MAX_CDP_CONNECTIONS, move || listener.accept().map(|(relay, _)| relay), serve_cdp)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slot_returns_when_dropped_and_the_bound_holds() {
        let live = Arc::new(AtomicUsize::new(0));
        let slots: Vec<_> =
            (0..MAX_CONNECTIONS).map(|_| Slot::take(&live, MAX_CONNECTIONS).expect("a free slot")).collect();
        assert!(Slot::take(&live, MAX_CONNECTIONS).is_none(), "the bound admits no more");
        assert_eq!(live.load(Ordering::Relaxed), MAX_CONNECTIONS);
        drop(slots);
        assert_eq!(live.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_connection_is_carried_both_ways_with_its_half_close() {
        use std::os::unix::net::UnixListener;
        let scratch = crate::Scratch::new("forward");
        let socket = scratch.0.join("proxy.sock");
        let proxy = UnixListener::bind(&socket).unwrap();
        let echo = std::thread::spawn(move || {
            let (mut stream, _) = proxy.accept().unwrap();
            let mut asked = Vec::new();
            stream.read_to_end(&mut asked).unwrap();
            stream.write_all(&[b"echo:".as_slice(), &asked].concat()).unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        let gate = Gate::new(scratch.path());
        let forwarder = std::thread::spawn(move || serve(accepted, socket.to_str().unwrap(), &gate));
        client.write_all(b"ping").unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"echo:ping");
        echo.join().unwrap();
        forwarder.join().unwrap();
    }

    #[test]
    fn a_devtools_connection_ends_whole_once_devtools_closes() {
        // DevTools answers once, then closes (Chrome exited); the client keeps its own side open and sends nothing more,
        // as the driver's pooled connection can: the connection ends all the same, and with it its slot.
        let devtools = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = devtools.local_addr().unwrap();
        let chrome = std::thread::spawn(move || {
            let (mut stream, _) = devtools.accept().unwrap();
            stream.write_all(b"bye").unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (accepted, _) = listener.accept().unwrap();
        let far = TcpStream::connect(address).unwrap();
        let (done, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            both_ways(&accepted, &far, None, Ends::Whole);
            done.send(()).unwrap();
        });
        // A connection that never ends fails here, not by hanging the run.
        client.set_read_timeout(Some(std::time::Duration::from_secs(5))).unwrap();
        let mut answer = Vec::new();
        client.read_to_end(&mut answer).unwrap();
        assert_eq!(answer, b"bye");
        ended.recv_timeout(std::time::Duration::from_secs(5)).expect("the connection ended");
        chrome.join().unwrap();
        drop(client);
    }

    #[test]
    fn the_cap_fits_the_descriptor_limit() {
        // Docker's default soft limit leaves room for the whole bound, as does no limit at all.
        assert_eq!(connection_cap(Some(1024)), Some(MAX_CONNECTIONS));
        assert_eq!(connection_cap(None), Some(MAX_CONNECTIONS));
        assert_eq!(connection_cap(Some(512)), Some(128));
        assert_eq!(connection_cap(Some(256 + 2 * 32)), Some(32));
        assert_eq!(connection_cap(Some(256 + 2 * 32 - 1)), None, "fewer than Chromium needs");
        assert_eq!(connection_cap(Some(0)), None);
    }

    #[test]
    fn a_slot_returns_when_its_thread_unwinds() {
        let live = Arc::new(AtomicUsize::new(0));
        let slot = Slot::take(&live, MAX_CONNECTIONS).expect("a free slot");
        let thread = std::thread::spawn(move || {
            let _slot = slot;
            panic!("the connection's thread failed");
        });
        assert!(thread.join().is_err());
        assert_eq!(live.load(Ordering::Relaxed), 0);
    }
}
