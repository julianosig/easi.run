//! The hostile-client requirements (docs/design.md §3.2), against the real `display` binary.
//!
//! Every test starts its own compositor on private sockets, lets a hostile client cross one bound, and asserts that
//! the compositor disconnects that client, stays up, and then serves a fresh well-behaved client end to end (a
//! toplevel with real shared-memory pixels and a frame callback).

use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use display_tests::compositor::{Compositor, OUTPUT, Options, current_uid};
use display_tests::wayland::{
    Client, Pool, TIMEOUT, Window, assert_serves, commit_requests, connect_socket, memfd, raw_flood, request,
    send_with_fds, served, string_request, sync_request, write_at,
};
use wayland_client::Proxy;
use wayland_client::protocol::{
    wl_buffer::WlBuffer, wl_data_device_manager::WlDataDeviceManager, wl_keyboard::WlKeyboard, wl_output, wl_shm,
};
use wayland_protocols::xdg::shell::client::xdg_positioner::{self, XdgPositioner};
use wayland_protocols_wlr::virtual_pointer::v1::client::zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1;

// The display's own bounds, read from its source; the tests prove each one from outside the process.
#[allow(dead_code)]
#[path = "../../display/src/limits.rs"]
mod limits;
use limits::{
    MAX_AGENT_CLIENTS, MAX_BROWSER_CLIENTS, MAX_CLIENT_ID, MAX_INJECT_LINE, MAX_INJECT_TEXT, MAX_KEYBOARDS,
    MAX_MESSAGE_FDS, MAX_OBJECTS, MAX_PENDING_EVENT_BYTES, MAX_PENDING_SUBSURFACE_COMMITS, MAX_POOL_BYTES, MAX_POOLS,
    MAX_POSITIONER_EXTENT, MAX_SUBSURFACES, MAX_SURFACES, MAX_UNUSED_FDS,
};
// In the units the Wayland requests take them.
const MAX_STRIDE_PADDING: i32 = limits::MAX_STRIDE_PADDING as i32;
const MAX_PIXEL_OUTPUTS: i32 = limits::MAX_PIXEL_OUTPUTS as i32;
/// The left mouse button's evdev code.
const BTN_LEFT: u32 = 0x110;

/// Runs `attack` on a fresh client and asserts that the compositor disconnects it and survives.
fn hostile(
    compositor: &mut Compositor,
    socket_of: fn(&Compositor) -> &std::path::Path,
    attack: impl FnOnce(&mut Client),
) {
    let mut client = Client::connect(socket_of(compositor));
    attack(&mut client);
    // A protocol error when the compositor names the offending object, EOF when it drops the connection.
    let why = client.expect_disconnect(TIMEOUT);
    eprintln!("disconnected: {why}");
    compositor.assert_alive();
}

/// The keymap format `zwp_virtual_keyboard_v1.keymap` takes (`XKB_V1`).
const XKB_V1: u32 = 1;

/// Binds the seat's keyboard, shows a 64 x 64 toplevel, and waits for it and the seat's keymap.
fn show_with_keymap(c: &mut Client) -> (Window, Pool, WlBuffer) {
    let _keyboard = c.keyboard();
    let (window, pool, buffer) = c.window_with_buffer(64, 64);
    let shown = c.present(&window.surface, &buffer, (0, 0, 64, 64));
    c.wait(2 * TIMEOUT, |app| app.done.contains(&shown) && app.keymap.is_some()).expect("shown, with a keymap");
    (window, pool, buffer)
}

/// The agent presses and releases A (key 30) through a virtual keyboard with the seat's keymap, which is accepted.
fn agent_types_a(compositor: &Compositor, keymap: &OwnedFd, size: u32) {
    let mut agent_client = Client::connect(agent(compositor));
    let keyboard = agent_client.virtual_keyboard();
    keyboard.keymap(XKB_V1, keymap.as_fd(), size);
    keyboard.key(0, 30, 1);
    keyboard.key(1, 30, 0);
    agent_client.sync().expect("the agent's keymap and keys are accepted");
}

fn browser(compositor: &Compositor) -> &std::path::Path {
    &compositor.browser_socket
}

fn agent(compositor: &Compositor) -> &std::path::Path {
    compositor.agent_socket.as_deref().expect("an agent socket")
}

/// Fails with `what` and why when `result` is an error, once the compositor is known to be up.
fn answered(compositor: &mut Compositor, result: Result<(), String>, what: &str) {
    if let Err(why) = result {
        compositor.assert_alive();
        panic!("{what}: {why}\n{}", compositor.log());
    }
}

/// The ending of every test: the compositor is up and serves the next client.
fn serves_next(compositor: &mut Compositor) {
    compositor.assert_alive();
    assert_serves(&compositor.browser_socket);
    compositor.assert_alive();
}

#[test]
fn pools_over_the_size_or_count_limit_disconnect() {
    let mut compositor = Compositor::start();
    // The bounds are the socket's: a neighbour's pool of half the byte limit counts against every other client of the
    // browser socket, and stays alive beside them. The memfds are sparse, so no test allocates this memory.
    let mut neighbour = Client::connect(&compositor.browser_socket);
    let _half = neighbour.pool(MAX_POOL_BYTES / 2);
    neighbour.sync().expect("a pool of half the byte limit is accepted");

    hostile(&mut compositor, browser, |c| drop(c.pool(MAX_POOL_BYTES / 2 + 4096)));
    hostile(&mut compositor, browser, |c| {
        let first = c.pool(MAX_POOL_BYTES / 4);
        c.sync().expect("up to the byte limit is accepted");
        let second = c.pool(MAX_POOL_BYTES / 4 + 4096);
        drop((first, second));
    });
    hostile(&mut compositor, browser, |c| {
        let fd = memfd(4096);
        for _ in 0..MAX_POOLS - 1 {
            c.shm.create_pool(fd.as_fd(), 4096, &c.qh, ());
        }
        c.sync().expect("MAX_POOLS pools are accepted, the neighbour's with them");
        c.shm.create_pool(fd.as_fd(), 4096, &c.qh, ());
    });
    for size in [0, -4096] {
        hostile(&mut compositor, browser, |c| {
            let fd = memfd(4096);
            c.shm.create_pool(fd.as_fd(), size, &c.qh, ());
        });
    }

    neighbour.sync().expect("the neighbour is unaffected");
    serves_next(&mut compositor);
}

#[test]
fn pool_descriptors_that_are_not_tmpfs_files_disconnect() {
    let mut compositor = Compositor::start();
    let mut offer = |fd: OwnedFd, size: i32| {
        hostile(&mut compositor, browser, |c| {
            c.shm.create_pool(fd.as_fd(), size, &c.qh, ());
        })
    };

    // A regular file on a disk file system: a read could block on it, so it is refused. The first of the build's own
    // directories and /var/tmp that is not tmpfs holds the file.
    const TMPFS_MAGIC: u64 = 0x0102_1994;
    let dir = [env!("CARGO_TARGET_TMPDIR"), env!("CARGO_MANIFEST_DIR"), "/var/tmp"]
        .into_iter()
        .map(std::path::Path::new)
        .find(|dir| rustix::fs::statfs(*dir).expect("statfs").f_type as u64 != TMPFS_MAGIC)
        .expect("a build directory on a disk file system");
    let path = dir.join(format!("hostile-pool-{}", std::process::id()));
    let file = std::fs::File::create(&path).expect("a regular file");
    file.set_len(4096).expect("size it");
    std::fs::remove_file(&path).expect("unlink it");
    offer(file.into(), 4096);
    let (read, _write) = rustix::pipe::pipe().expect("a pipe");
    offer(read, 4096);
    let (socket, _peer) = UnixStream::pair().expect("a socket pair");
    offer(socket.into(), 4096);
    // `/dev` is devtmpfs, which reports the tmpfs magic: only the regular-file check stops a device.
    offer(std::fs::File::open("/dev/zero").expect("/dev/zero").into(), 4096);
    // A memfd shorter than the pool it claims to be.
    offer(memfd(4096), 8192);

    serves_next(&mut compositor);
}

#[test]
fn buffers_with_bad_geometry_disconnect() {
    let mut compositor = Compositor::start();
    const POOL: i32 = 64 * 1024;
    // At the bounds: padding of exactly MAX_STRIDE_PADDING, a buffer ending exactly at the pool's end.
    let mut fine = Client::connect(&compositor.browser_socket);
    let pool = fine.pool(POOL as usize);
    fine.buffer(&pool, 0, 16, 16, 64 + MAX_STRIDE_PADDING);
    fine.buffer(&pool, 0, 128, 128, 512);
    fine.buffer(&pool, POOL - 64, 16, 1, 64);
    fine.sync().expect("buffers at the bounds are accepted");

    let bad: &[(&str, i32, i32, i32, i32)] = &[
        ("stride below width * 4", 0, 16, 16, 60),
        ("stride not a multiple of 4", 0, 16, 16, 66),
        ("padding beyond the bound", 0, 16, 16, 64 + MAX_STRIDE_PADDING + 4),
        ("zero width", 0, 0, 16, 64),
        ("zero height", 0, 16, 0, 64),
        ("negative width", 0, -16, 16, 64),
        ("negative height", 0, 16, -16, 64),
        ("negative stride", 0, 16, 16, -64),
        ("negative offset", -64, 16, 16, 64),
        ("last row past the pool's end", 0, 128, 129, 512),
        ("offset past the pool's end", POOL - 60, 16, 1, 64),
        ("offset at i32::MAX", i32::MAX, 16, 1, 64),
    ];
    for &(case, offset, width, height, stride) in bad {
        eprintln!("case: {case}");
        hostile(&mut compositor, browser, |c| {
            let pool = c.pool(POOL as usize);
            c.buffer(&pool, offset, width, height, stride);
        });
    }
    hostile(&mut compositor, browser, |c| {
        let pool = c.pool(POOL as usize);
        pool.pool.create_buffer(0, 16, 16, 32, wl_shm::Format::Rgb565, &c.qh, ());
    });

    fine.sync().expect("the well-formed client is unaffected");
    serves_next(&mut compositor);
}

#[test]
fn buffers_larger_than_the_output_disconnect() {
    let mut compositor = Compositor::start();
    let (w, h) = OUTPUT;
    let mut fine = Client::connect(&compositor.browser_socket);
    let _buffer = fine.buffer_with_pool(w, h);
    fine.sync().expect("a buffer of exactly the output's size is accepted");

    for (width, height) in [(w + 1, 1), (1, h + 1), (w + 1, h + 1)] {
        hostile(&mut compositor, browser, |c| {
            let _buffer = c.buffer_with_pool(width, height);
        });
    }
    serves_next(&mut compositor);
}

/// The `SIGBUS` case: a pool shrunk under the compositor between a commit and the frame that reads it.
#[test]
fn a_pool_truncated_before_the_frame_disconnects() {
    // One composition and one frame per second leave a wide, deterministic window between the commit and the read.
    let mut compositor = Compositor::start_with(Options { max_fps: 1, compose_gap_ms: 1000, ..Options::default() });
    for truncate_to in [0, 64 * 48 * 4 / 2] {
        hostile(&mut compositor, browser, |c| {
            let (window, pool, buffer) = c.window_with_buffer(64, 48);
            write_at(&pool.fd, &[0x40; 64 * 48 * 4], 0);
            c.show(&window.surface, &buffer, 64, 48).expect("the first frame");
            // The next frame is now about a second away: commit, then pull the memory out from under it.
            c.present(&window.surface, &buffer, (0, 0, 64, 48));
            c.flush().expect("the commit is sent");
            c.sync().expect("the commit is processed");
            rustix::fs::ftruncate(&pool.fd, truncate_to as u64).expect("truncate the pool");
        });
    }
    // Both disconnects came from the short read, not from another check.
    let log = compositor.log();
    assert_eq!(log.matches("message: \"unreadable shared memory\"").count(), 2, "{log}");
    serves_next(&mut compositor);
}

#[test]
fn pool_resizes_that_shrink_or_cross_the_limit_disconnect() {
    let mut compositor = Compositor::start();
    let mut fine = Client::connect(&compositor.browser_socket);
    let pool = fine.pool(4096);
    rustix::fs::ftruncate(&pool.fd, 8192).expect("grow the file");
    pool.pool.resize(8192);
    fine.buffer(&pool, 4096, 16, 16, 64);
    fine.sync().expect("a pool grown with its file is accepted, and its new bytes are usable");

    hostile(&mut compositor, browser, |c| {
        let pool = c.pool(8192);
        pool.pool.resize(4096);
    });
    hostile(&mut compositor, browser, |c| {
        let pool = c.pool(4096);
        rustix::fs::ftruncate(&pool.fd, (MAX_POOL_BYTES + 8192) as u64).expect("grow the file");
        pool.pool.resize((MAX_POOL_BYTES + 8192) as i32);
    });
    hostile(&mut compositor, browser, |c| {
        let pool = c.pool(4096);
        pool.pool.resize(8192);
    });
    hostile(&mut compositor, browser, |c| {
        let pool = c.pool(4096);
        pool.pool.resize(-1);
    });
    fine.sync().expect("the well-formed client is unaffected");
    serves_next(&mut compositor);
}

#[test]
fn surface_and_subsurface_floods_disconnect() {
    let mut compositor = Compositor::start();
    hostile(&mut compositor, browser, |c| {
        let surfaces: Vec<_> = (0..MAX_SURFACES).map(|_| c.surface()).collect();
        c.sync().expect("MAX_SURFACES surfaces are accepted");
        for _ in 0..MAX_SURFACES {
            c.surface();
        }
        drop(surfaces);
    });
    hostile(&mut compositor, browser, |c| {
        let parent = c.surface();
        let mut children = Vec::new();
        for _ in 0..MAX_SUBSURFACES {
            let child = c.surface();
            children.push(c.subcompositor.get_subsurface(&child, &parent, &c.qh, ()));
        }
        c.sync().expect("MAX_SUBSURFACES subsurfaces are accepted");
        for _ in 0..MAX_SUBSURFACES {
            let child = c.surface();
            children.push(c.subcompositor.get_subsurface(&child, &parent, &c.qh, ()));
        }
    });
    serves_next(&mut compositor);
}

/// A browser gives the same surface a subsurface again each time it shows it and destroys that subsurface each time it
/// hides it: a surface counts once against the subsurface bound, however often it is made a subsurface.
#[test]
fn a_surface_made_a_subsurface_again_and_again_counts_once() {
    let mut compositor = Compositor::start();
    let mut client = Client::connect(&compositor.browser_socket);
    let parent = client.surface();
    let child = client.surface();
    for _ in 0..MAX_SUBSURFACES * 4 {
        client.subcompositor.get_subsurface(&child, &parent, &client.qh, ()).destroy();
        client.sync().expect("a shown and hidden subsurface is no flood");
    }
    drop(client);
    serves_next(&mut compositor);
}

/// Objects a client creates and never commits or destroys (here frame callbacks; presentation feedback and regions
/// count the same) are bounded by one live-object limit across every interface.
#[test]
fn an_object_flood_disconnects() {
    let mut compositor = Compositor::start();
    hostile(&mut compositor, browser, |c| {
        let surface = c.surface();
        for _ in 0..MAX_OBJECTS / 2 {
            let token = c.token();
            surface.frame(&c.qh, token);
        }
        c.sync().expect("half the object limit is accepted");
        for _ in 0..MAX_OBJECTS {
            let token = c.token();
            surface.frame(&c.qh, token);
        }
    });
    serves_next(&mut compositor);
}

/// Every keyboard gets the seat's keymap with a descriptor, which stays in flight until the client reads it, released
/// keyboard or not: a client that creates and releases keyboards in a loop without reading disconnects past its bound.
#[test]
fn keyboards_created_and_released_in_a_loop_disconnect() {
    let mut compositor = Compositor::start();
    hostile(&mut compositor, browser, |c| {
        let seat = c.seat();
        for _ in 0..MAX_KEYBOARDS {
            seat.get_keyboard(&c.qh, ()).release();
        }
        c.sync().expect("keyboards within the bound are accepted");
        for _ in 0..MAX_OBJECTS {
            seat.get_keyboard(&c.qh, ()).release();
        }
    });
    serves_next(&mut compositor);
}

/// A client that holds a keyboard and stops reading while a person types characters the keymap has no key for: each
/// one sends every keyboard a new keymap with a descriptor. The relay counts the descriptors of the events the client
/// leaves unread and disconnects it within its bound, long before the library's own bounded buffer would have, with
/// thousands of keymaps on their way.
#[test]
fn a_keyboard_that_stops_reading_while_keymaps_change_disconnects() {
    use display_protocol::frame::Link;
    use display_protocol::{KeyKind, MAX_TEXT, Message};
    let mut compositor = Compositor::start_with(Options { stream: true, ..Options::default() });
    let mut stalled = Client::connect(&compositor.browser_socket);
    let _keyboard = stalled.keyboard();
    stalled.sync().expect("a keyboard, with its keymap");
    let viewer = connect_socket(compositor.stream_socket.as_deref().expect("a stream socket"));
    // The person's viewer reads its stream, so only the stalled client leaves events unread.
    let stream = viewer.try_clone().expect("a second handle on the viewer's socket");
    std::thread::spawn(move || std::io::copy(&mut &stream, &mut std::io::sink()));
    let mut link = Link::Attach { viewer: 1 }.encode();
    link.extend(Link::Grant { lease_epoch: 1, holder: true }.encode());
    // Two characters in turn: every one of them is a keymap switch.
    let text = "éü".repeat(MAX_TEXT / "éü".len());
    for _ in 0..4 {
        link.extend(Link::relay(&Message::Key { lease_epoch: 1, kind: KeyKind::Text, code: 0, text: text.clone() }));
    }
    (&viewer).write_all(&link).expect("the person's text");
    let deadline = Instant::now() + 4 * TIMEOUT;
    while !compositor.log().contains("a client that does not read its events") {
        compositor.assert_alive();
        assert!(Instant::now() < deadline, "the stalled client kept its keymaps coming\n{}", compositor.log());
        std::thread::sleep(Duration::from_millis(20));
    }
    serves_next(&mut compositor);
}

/// A client that sends `wl_display.sync` one at a time and never reads gets one small pair of events (`done` and
/// `delete_id`, 24 bytes) per turn of the relay. The relay disconnects it past its bound of unread events, and before
/// then the compositor holds about the memory the bound counts, not an allocation of a whole read per pair.
#[test]
fn a_client_that_trickles_syncs_and_never_reads_disconnects_within_its_memory_bound() {
    let mut compositor = Compositor::start();
    let stream = connect_socket(&compositor.browser_socket);
    // A compositor that stops reading fails the write, and the test, instead of hanging it.
    stream.set_write_timeout(Some(TIMEOUT)).expect("a write timeout");
    let rss_before = compositor.rss_kib();
    let deadline = Instant::now() + 12 * TIMEOUT;
    let (mut sent, mut grown) = (0u32, 0);
    // Ids cycle, each one long free again by its next use.
    while (&stream).write_all(&sync_request(2 + sent % 1024)).is_ok() {
        sent += 1;
        assert!(Instant::now() < deadline, "the compositor kept a client that never reads ({sent} syncs)");
        // Sampled while the events wait: the disconnection frees them.
        if sent % 256 == 0 {
            grown = grown.max(compositor.rss_kib().saturating_sub(rss_before));
        }
        // One sync per turn: the compositor reads each before the next comes.
        std::thread::sleep(Duration::from_micros(100));
    }
    eprintln!("{sent} syncs left unread; RSS +{grown} KiB at most");
    assert!(compositor.log().contains("a client that does not read its events"), "{}", compositor.log());
    let bound = (MAX_PENDING_EVENT_BYTES / 1024) as u64;
    assert!(grown < 4 * bound, "the compositor held {grown} KiB for a bound of {bound} KiB of unread events");
    serves_next(&mut compositor);
}

/// Writes `flood` raw on `stream` and asserts that the compositor then disconnects it, reading at most `limit` bytes of
/// its events.
fn expect_raw_disconnect(mut stream: &UnixStream, flood: &[u8], limit: u64) {
    let _ = stream.write_all(flood);
    stream.set_read_timeout(Some(TIMEOUT)).expect("a read timeout");
    let mut events = Vec::new();
    let ended = stream.take(limit).read_to_end(&mut events);
    assert!(ended.is_ok(), "the compositor disconnects the client: {ended:?}");
}

/// Objects created and destroyed under ever higher ids keep the live count low but would grow the library's id map:
/// an id above the limit disconnects. The attack is written raw, since a well-behaved library reuses free ids.
#[test]
fn ever_higher_object_ids_disconnect() {
    let mut compositor = Compositor::start();
    let stream = connect_socket(&compositor.browser_socket);
    let mut flood = Vec::new();
    // wl_display.sync (opcode 0) creates a callback the server destroys at once; ids 2.. never repeat.
    for id in 2..MAX_CLIENT_ID + 64 {
        flood.extend(sync_request(id));
    }
    expect_raw_disconnect(&stream, &flood, 64 << 20);
    serves_next(&mut compositor);
}

/// A client may allocate ids only in its own namespace: a request that creates an object under a server-namespace id
/// disconnects it (third_party/README.md: the library's patch).
#[test]
fn server_namespace_ids_disconnect() {
    let mut compositor = Compositor::start();
    let stream = connect_socket(&compositor.browser_socket);
    let flood: Vec<u8> = (0xff00_0000u32..0xff00_0040).flat_map(sync_request).collect();
    expect_raw_disconnect(&stream, &flood, 1 << 20);
    serves_next(&mut compositor);
}

/// A well-behaved client that measures how fast the compositor answers.
struct Probe {
    client: Client,
    window: Window,
}

impl Probe {
    fn new(compositor: &Compositor) -> Probe {
        let mut client = Client::connect(&compositor.browser_socket);
        let (window, _pool, buffer) = client.window_with_buffer(64, 64);
        client.show(&window.surface, &buffer, 64, 64).expect("the probe's first frame");
        Probe { client, window }
    }

    /// Asks for one frame after another while `running` holds; each must arrive within a second. Returns how many
    /// arrived and the slowest.
    fn frames_while(&mut self, running: &AtomicBool) -> (usize, Duration) {
        self.answers_while(running, "frame callback", |probe, token| {
            probe.window.surface.frame(&probe.client.qh, token);
            probe.window.surface.commit();
        })
    }

    /// Makes one `wl_display.sync` round trip after another while `running` holds, for a probe whose window is
    /// hidden and so gets no frames; each must be answered within a second. Returns how many and the slowest.
    fn syncs_while(&mut self, running: &AtomicBool) -> (usize, Duration) {
        self.answers_while(running, "sync answer", |probe, token| {
            probe.client.conn.display().sync(&probe.client.qh, token);
        })
    }

    /// Sends what `ask` writes for a fresh callback token while `running` holds and waits at most a second for that
    /// callback each time. Returns how many came back and the slowest.
    fn answers_while(&mut self, running: &AtomicBool, what: &str, ask: impl Fn(&Probe, u32)) -> (usize, Duration) {
        let (mut answers, mut slowest) = (0, Duration::ZERO);
        while running.load(Ordering::SeqCst) {
            let token = self.client.token();
            ask(self, token);
            let sent = Instant::now();
            self.client
                .wait(Duration::from_secs(1), |app| app.done.contains(&token))
                .unwrap_or_else(|why| panic!("no {what} within 1 s during the flood: {why}"));
            slowest = slowest.max(sent.elapsed());
            answers += 1;
        }
        (answers, slowest)
    }
}

const FLOOD: Duration = Duration::from_secs(2);

/// Runs `flood` on a thread of its own and `probe` here until it ends: what each returned.
fn during<F: Send, P>(flood: impl FnOnce() -> F + Send, probe: impl FnOnce(&AtomicBool) -> P) -> (F, P) {
    let flooding = AtomicBool::new(true);
    std::thread::scope(|scope| {
        let attacker = scope.spawn(|| {
            let flooded = flood();
            flooding.store(false, Ordering::SeqCst);
            flooded
        });
        let probed = probe(&flooding);
        (attacker.join().expect("the flood thread"), probed)
    })
}
/// The syncs of the sync flood: about a second's worth from the test client in the development profile.
const SYNC_FLOOD: usize = 100_000;

/// A tight loop of full-damage commits on the shown window, written straight onto the socket (no viewer, so nothing is
/// encoded; compositions coalesce behind the next frame): another client keeps getting answers within a second, and the
/// compositor's memory stays bounded however many commits arrive.
#[test]
fn a_commit_flood_keeps_the_compositor_responsive_and_bounded() {
    let mut compositor = Compositor::start();
    let (w, h) = OUTPUT;
    // The probe's window opens first, so the flood's window opens over it and is the one shown and composed. The
    // hidden probe gets no frames, so it measures the compositor with sync round trips.
    let mut probe = Probe::new(&compositor);

    let mut flood = Client::connect(&compositor.browser_socket);
    let (window, pool, buffer) = flood.window_with_buffer(w, h);
    write_at(&pool.fd, &vec![0x7f; (w * h * 4) as usize], 0);
    flood.show(&window.surface, &buffer, w, h).expect("the flood's first frame");
    let commit = commit_requests(&window.surface, &buffer, (w, h));
    let commit_bytes = commit.len();
    let rss_before = compositor.rss_kib();

    let flood = move || (raw_flood(flood.conn.as_fd(), FLOOD, |chunk| chunk.extend(commit.repeat(1024))), flood);
    let (((sent, error), _), (syncs, slowest)) = during(flood, |flooding| probe.syncs_while(flooding));
    let rss_after = compositor.rss_kib();
    eprintln!(
        "commit flood: {} commits in {FLOOD:?} (ended by {error:?}); {syncs} probe syncs, slowest {slowest:?}; \
         RSS {rss_before} KiB -> {rss_after} KiB",
        sent / commit_bytes
    );
    assert!(sent / commit_bytes >= 1000, "thousands of commits were sent ({})", sent / commit_bytes);
    assert!(syncs >= 10, "the probe ran during the flood ({syncs} syncs)");
    assert!(
        rss_after.saturating_sub(rss_before) < 64 * 1024,
        "RSS grew from {rss_before} KiB to {rss_after} KiB under the flood"
    );
    serves_next(&mut compositor);
}

/// Floods one request straight onto a client's socket for [`FLOOD`], each case in its own compositor so no case reuses
/// memory another freed; returns the requests sent, whether the compositor closed the connection, and how much its
/// memory grew.
fn list_flood(one: impl FnOnce(&mut Client) -> Vec<u8>) -> (usize, bool, u64) {
    let mut compositor = Compositor::start();
    let mut client = Client::connect(&compositor.browser_socket);
    let one = one(&mut client);
    client.sync().expect("the objects are created");
    let rss_before = compositor.rss_kib();
    let (sent, error) = raw_flood(client.conn.as_fd(), FLOOD, |chunk| chunk.extend(one.repeat(1024)));
    let grown = compositor.rss_kib().saturating_sub(rss_before);
    serves_next(&mut compositor);
    (sent / one.len(), error.is_some(), grown)
}

/// Requests that only add to a list the compositor keeps until a commit, or for the object's life: a flood of
/// `wl_surface.damage` without a commit collapses into whole-surface damage, and one of `wl_region.add` or
/// `wl_data_source.offer` disconnects the client. The compositor's memory stays bounded either way.
#[test]
fn request_lists_without_a_commit_stay_bounded() {
    let damage = list_flood(|c| request(c.surface().id().protocol_id(), 2, &[0, 0, 1, 1]));
    let region = list_flood(|c| {
        let region = c.compositor.create_region(&c.qh, ());
        request(region.id().protocol_id(), 1, &[0, 0, 1, 1])
    });
    let offer = list_flood(|c| {
        let manager = c.globals.bind::<WlDataDeviceManager, _, _>(&c.qh, 1..=3, ()).expect("wl_data_device_manager");
        let source = manager.create_data_source(&c.qh, ());
        string_request(source.id().protocol_id(), 0, "text/x-hostile")
    });
    let cases = [("damage", damage), ("region", region), ("offer", offer)];
    for (case, (sent, closed, grown)) in cases {
        eprintln!("{case} flood: {sent} requests, closed {closed}, RSS +{grown} KiB");
    }
    for (case, (_, _, grown)) in cases {
        assert!(grown < 4 * 1024, "the {case} flood grew the compositor by {grown} KiB");
    }
    assert!(damage.0 >= 100_000 && !damage.1, "damage is valid however much of it comes: {damage:?}");
    assert!(region.1 && offer.1, "region and offer floods disconnect: {region:?} {offer:?}");
}

/// A synchronized subsurface's commit waits for its parent's, and the compositor keeps each one until then: a flood
/// of damage and commits on one whose parent never commits disconnects the client past a few pending commits, and the
/// compositor's memory stays bounded. Commits the parent's commit applies no longer count.
#[test]
fn synchronized_subsurface_commits_pending_their_parent_stay_bounded() {
    let mut compositor = Compositor::start();
    let mut client = Client::connect(&compositor.browser_socket);
    let parent = client.surface();
    let child = client.surface();
    let _subsurface = client.subcompositor.get_subsurface(&child, &parent, &client.qh, ());
    for _ in 0..4 * MAX_PENDING_SUBSURFACE_COMMITS {
        for _ in 0..MAX_PENDING_SUBSURFACE_COMMITS {
            child.damage_buffer(0, 0, 1, 1);
            child.commit();
        }
        parent.commit();
    }
    client.sync().expect("commits the parent's commit applies are accepted however many come");
    drop(client);

    // A parent's commit that applies an older commit of the child, and none of the newer ones, leaves them counted.
    hostile(&mut compositor, browser, |c| {
        let (root, parent, child) = (c.surface(), c.surface(), c.surface());
        let middle = c.subcompositor.get_subsurface(&parent, &root, &c.qh, ());
        let leaf = c.subcompositor.get_subsurface(&child, &parent, &c.qh, ());
        child.commit();
        parent.commit(); // the parent's pending transaction now holds the child's first commit
        middle.set_desync();
        leaf.set_desync();
        child.commit(); // applied at once, with the first
        leaf.set_sync();
        for _ in 0..MAX_PENDING_SUBSURFACE_COMMITS {
            child.damage_buffer(0, 0, 1, 1);
            child.commit();
        }
        leaf.set_desync();
        parent.commit(); // applies the held transaction, which has none of the child's newer commits
        leaf.set_sync();
        child.damage_buffer(0, 0, 1, 1);
        child.commit();
    });

    let (sent, closed, grown) = list_flood(|c| {
        let parent = c.surface();
        let child = c.surface();
        c.subcompositor.get_subsurface(&child, &parent, &c.qh, ());
        let id = child.id().protocol_id();
        [request(id, 9, &[0, 0, 1, 1]), request(id, 6, &[])].concat()
    });
    eprintln!("synchronized subsurface flood: {sent} damage and commit pairs, closed {closed}, RSS +{grown} KiB");
    assert!(closed, "the flood disconnects");
    assert!(grown < 4 * 1024, "the flood grew the compositor by {grown} KiB");
    serves_next(&mut compositor);
}

/// The same for a request the protocol library answers by itself (`wl_display.sync`), from a client that reads every
/// reply, so the ids the compositor frees are used again: for the whole flood, a fixed count of syncs however fast the
/// test client sends them, no client holds the event loop.
#[test]
fn a_request_flood_keeps_the_compositor_responsive() {
    let mut compositor = Compositor::start();
    let mut probe = Probe::new(&compositor);
    let mut flooder = Client::connect(&compositor.browser_socket);
    let flood = move || {
        let mut sent = 0usize;
        // Batches of 1024, each followed by a roundtrip that reads their answers (token 0: never waited on).
        let error = loop {
            if sent >= SYNC_FLOOD {
                break None;
            }
            for _ in 0..1024 {
                flooder.conn.display().sync(&flooder.qh, 0);
            }
            sent += 1024;
            if let Err(why) = flooder.sync() {
                break Some(why);
            }
        };
        (sent, error, flooder)
    };
    let ((sent, error, _), (frames, slowest)) = during(flood, |flooding| probe.frames_while(flooding));
    eprintln!("sync flood: {sent} syncs (ended by {error:?}); {frames} probe frames, slowest {slowest:?}");
    assert!(error.is_none(), "the flooding client was disconnected after {sent} syncs: {error:?}");
    // Every probe frame came within a second, for the whole flood.
    assert!(frames >= 10, "the probe ran during the flood ({frames} frames)");
    serves_next(&mut compositor);
}

/// Thousands of pools on fresh memfds, created and destroyed: the compositor keeps no descriptor of a destroyed
/// pool, including one a buffer outlived, and frees every descriptor of a client it disconnects.
#[test]
fn a_pool_descriptor_storm_leaves_no_descriptor_behind() {
    let mut compositor = Compositor::start();
    let mut storm = Client::connect(&compositor.browser_socket);
    storm.sync().expect("connected");
    let baseline = compositor.fd_count();
    for round in 0..5_000 {
        let pool = storm.pool(4096);
        if round % 2 == 0 {
            let buffer = storm.buffer(&pool, 0, 16, 16, 64);
            pool.pool.destroy();
            buffer.destroy();
        } else {
            pool.pool.destroy();
        }
        drop(pool.fd);
        if round % 100 == 99 {
            storm.sync().expect("the storm client stays connected: destroyed pools are released");
        }
    }
    storm.sync().expect("the storm client stays connected");
    let after_storm = compositor.fd_count();
    assert!(after_storm <= baseline, "descriptors leaked: {baseline} before, {after_storm} after the storm");

    // The same storm without destroying: the client crosses MAX_POOLS and is disconnected with its pools.
    hostile(&mut compositor, browser, |c| {
        for _ in 0..MAX_POOLS + 8 {
            let pool = c.pool(4096);
            std::mem::forget(pool.pool);
        }
    });
    wait_for_fds(&compositor, baseline, Compositor::fd_count);
    serves_next(&mut compositor);
}

/// Waits until the compositor holds no more than `limit` descriptors, as `count` counts them.
fn wait_for_fds(compositor: &Compositor, limit: usize, count: impl Fn(&Compositor) -> usize) {
    let deadline = Instant::now() + TIMEOUT;
    while count(compositor) > limit {
        assert!(Instant::now() < deadline, "descriptors stayed open: {} > {limit}", count(compositor));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Descriptors in flight on Unix sockets count against their sender's user, up to the sender's descriptor limit. Here
/// the clients and the compositor are one user, and the compositor's limit is the one it sets itself (in a session the
/// browser, the agent, and the display are three users), so the tests that keep a thousand descriptors in flight take
/// turns.
static STRAYS: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Reads `stream`'s events until the callback `id` is done: the compositor dispatched every request before its sync.
fn wait_for_callback(stream: &UnixStream, id: u32) {
    stream.set_read_timeout(Some(TIMEOUT)).expect("a read timeout");
    let mut events = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let mut at = 0;
        while let Some(header) = events.get(at..at + 8) {
            let object = u32::from_ne_bytes(header[..4].try_into().expect("four bytes"));
            let word = u32::from_ne_bytes(header[4..].try_into().expect("four bytes"));
            if object == id && word & 0xffff == 0 {
                return;
            }
            at += (word >> 16).max(8) as usize;
        }
        let n = (&*stream).read(&mut chunk).expect("the compositor's events");
        assert!(n > 0, "the compositor closed the connection before the callback {id}");
        events.extend_from_slice(&chunk[..n]);
    }
}

/// Descriptors attached to requests that take none: the compositor holds at most `MAX_UNUSED_FDS` of them for a
/// client, then disconnects it and frees them all.
#[test]
fn stray_descriptors_are_bounded_and_disconnect() {
    let _turn = STRAYS.lock().unwrap_or_else(|e| e.into_inner());
    let mut compositor = Compositor::start();
    // The stray descriptors are all /dev/null, which the compositor otherwise holds only as its stdin.
    let baseline = compositor.fds_on("/dev/null");
    let stream = connect_socket(&compositor.browser_socket);
    stream.set_nonblocking(true).expect("non-blocking");
    let null = std::fs::File::open("/dev/null").expect("/dev/null");
    let fds = [null.as_fd(); MAX_MESSAGE_FDS];
    let (mut peak, mut sent, mut closed) = (0, 0, None);
    let mut sink = [0u8; 4096];
    for id in 2u32..2_002 {
        match send_with_fds(&stream, &sync_request(id), &fds) {
            Ok(_) => sent += 1,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(1)),
            Err(e) => {
                closed = Some(e);
                break;
            }
        }
        while let Ok(n) = (&stream).read(&mut sink) {
            if n == 0 {
                break;
            }
        }
        if id % 8 == 0 {
            peak = peak.max(compositor.fds_on("/dev/null"));
        }
    }
    compositor.assert_alive();
    eprintln!(
        "stray descriptors: {sent} messages of {MAX_MESSAGE_FDS} sent, ended by {closed:?}; /dev/null fds {baseline} -> \
         peak {peak}"
    );
    assert!(closed.is_some(), "the client sending stray descriptors stayed connected");
    // The bound, and one message in flight.
    assert!(
        peak <= baseline + MAX_UNUSED_FDS + MAX_MESSAGE_FDS,
        "the compositor hoarded stray descriptors: {baseline} -> {peak}"
    );
    wait_for_fds(&compositor, baseline, |c| c.fds_on("/dev/null"));
    serves_next(&mut compositor);
}

/// Every Wayland client but one, the agent's as well as the browser's, holds stray descriptors just under its own
/// bound: under the descriptor limit it sets itself, the compositor keeps every one of them connected and still serves
/// the last client.
#[test]
fn stray_descriptors_of_every_client_leave_room_for_the_last() {
    let _turn = STRAYS.lock().unwrap_or_else(|e| e.into_inner());
    let mut compositor = Compositor::start_with_agent();
    // The stray descriptors are all /dev/null, which the compositor otherwise holds only as its stdin.
    let baseline = compositor.fds_on("/dev/null");
    let null = std::fs::File::open("/dev/null").expect("/dev/null");
    let fds = [null.as_fd(); MAX_MESSAGE_FDS];
    let messages = MAX_UNUSED_FDS / fds.len();
    let sockets = [
        (browser(&compositor).to_owned(), MAX_BROWSER_CLIENTS - 1),
        (agent(&compositor).to_owned(), MAX_AGENT_CLIENTS),
    ];
    let mut strays = Vec::new();
    for (socket, clients) in sockets {
        for _ in 0..clients {
            let stream = connect_socket(&socket);
            let last = 1 + messages as u32;
            for id in 2..=last {
                send_with_fds(&stream, &sync_request(id), &fds).expect("stray descriptors");
            }
            wait_for_callback(&stream, last);
            stream.set_nonblocking(true).expect("non-blocking");
            strays.push(stream);
        }
    }
    let held = baseline + strays.len() * messages * fds.len();
    let deadline = Instant::now() + TIMEOUT;
    while compositor.fds_on("/dev/null") < held {
        let took = compositor.fds_on("/dev/null");
        assert!(Instant::now() < deadline, "the compositor took {took} stray descriptors of {held}");
        std::thread::sleep(Duration::from_millis(20));
    }
    eprintln!("{} clients hold {} stray descriptors; fds {}", strays.len(), held - baseline, compositor.fd_count());
    serves_next(&mut compositor);
    let mut sink = [0u8; 4096];
    for stream in &strays {
        loop {
            match (&*stream).read(&mut sink) {
                Ok(0) => panic!("a client within its descriptor bound was disconnected"),
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => panic!("a client within its descriptor bound was disconnected: {e}"),
            }
        }
    }
}

#[test]
fn scaled_or_transformed_buffers_disconnect() {
    let mut compositor = Compositor::start();
    type Setup = fn(&wayland_client::protocol::wl_surface::WlSurface);
    let setups: [Setup; 3] = [
        |s| s.set_buffer_scale(2),
        |s| s.set_buffer_transform(wl_output::Transform::_90),
        |s| s.set_buffer_transform(wl_output::Transform::Flipped),
    ];
    for setup in setups {
        hostile(&mut compositor, browser, |c| {
            let (window, _pool, buffer) = c.window_with_buffer(64, 64);
            setup(&window.surface);
            c.present(&window.surface, &buffer, (0, 0, 64, 64));
        });
    }
    serves_next(&mut compositor);
}

/// The compositor checks the peer uid of every connection. The real cross-uid topology (the browser container's
/// uid A against the display's uid B) is proven by the container tests in security.rs; here the browser socket is
/// configured for another uid than the test's, so the same check refuses this process.
#[test]
fn a_connection_from_another_uid_is_refused() {
    let me = current_uid();
    let mut compositor =
        Compositor::start_with(Options { browser_uid: me.wrapping_add(1), agent_uid: Some(me), ..Options::default() });
    let mut stream = connect_socket(&compositor.browser_socket);
    stream.set_read_timeout(Some(TIMEOUT)).expect("a read timeout");
    let mut byte = [0u8; 1];
    match stream.read(&mut byte) {
        Ok(0) => {}
        Ok(_) => panic!("the compositor spoke to a connection from another uid"),
        Err(e) => assert!(
            e.kind() == std::io::ErrorKind::ConnectionReset,
            "the connection from another uid was not closed: {e}"
        ),
    }
    // The refused connection never got a client: a Wayland handshake on it fails.
    assert!(!served(&compositor.browser_socket), "a Wayland client from another uid was served");
    compositor.assert_alive();
    // The compositor still serves the uid it accepts.
    Client::connect(agent(&compositor)).sync().expect("the accepted uid is served");
    compositor.assert_alive();
}

#[test]
fn a_toplevel_from_the_agent_socket_disconnects() {
    let mut compositor = Compositor::start_with_agent();
    hostile(&mut compositor, agent, |c| {
        let surface = c.surface();
        let xdg_surface = c.wm_base.get_xdg_surface(&surface, &c.qh, ());
        let toplevel = xdg_surface.get_toplevel(&c.qh, ());
        surface.commit();
        drop((xdg_surface, toplevel));
    });
    // The agent may still connect to observe, and the browser's toplevel still works.
    Client::connect(agent(&compositor)).sync().expect("the agent connects again");
    serves_next(&mut compositor);
}

#[test]
fn a_connection_flood_is_bounded_per_socket() {
    let mut compositor = Compositor::start();
    let mut clients: Vec<Client> =
        (0..MAX_BROWSER_CLIENTS).map(|_| Client::connect(&compositor.browser_socket)).collect();
    for client in &mut clients {
        client.sync().expect("a client within the limit is served");
    }
    // One more connection on the same socket is refused, and the compositor stays up.
    assert!(!served(&compositor.browser_socket), "a client over the per-socket limit was served");
    compositor.assert_alive();
    // Closing one frees its slot for the next client, once the compositor has seen the hang-up (later under load).
    drop(clients.pop());
    let deadline = Instant::now() + TIMEOUT;
    while !served(&compositor.browser_socket) {
        assert!(Instant::now() < deadline, "a freed slot never served the next client");
        std::thread::sleep(Duration::from_millis(20));
    }
    compositor.assert_alive();
}

/// A client killed twice before it is gone (two of its subsurfaces past a bound in its parent's one commit) frees its
/// slot once: the socket then serves exactly its limit of clients, no fewer and no more.
#[test]
fn a_client_killed_twice_frees_its_slot_once() {
    let mut compositor = Compositor::start();
    hostile(&mut compositor, browser, |c| {
        let parent = c.surface();
        let pool = c.pool(64 * 64 * 4);
        let mut children = Vec::new();
        for _ in 0..2 {
            let child = c.surface();
            let subsurface = c.subcompositor.get_subsurface(&child, &parent, &c.qh, ());
            let buffer = c.buffer(&pool, 0, 64, 64, 256);
            child.set_buffer_scale(2);
            child.attach(Some(&buffer), 0, 0);
            child.commit();
            children.push((child, subsurface, buffer));
        }
        // Applies both children's commits, each refused.
        parent.commit();
    });
    let deadline = Instant::now() + TIMEOUT;
    while !served(&compositor.browser_socket) {
        assert!(Instant::now() < deadline, "the killed client's slot was never freed");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut clients: Vec<Client> =
        (0..MAX_BROWSER_CLIENTS).map(|_| Client::connect(&compositor.browser_socket)).collect();
    for client in &mut clients {
        client.sync().expect("a client within the limit is served");
    }
    assert!(!served(&compositor.browser_socket), "a client over the limit was served");
    compositor.assert_alive();
}

/// The agent's virtual keyboard checks its keymap's descriptor the way pools are checked, and never maps, reads, or
/// compiles the keymap: a declared size past the file's end (which a mapping turns into a `SIGBUS`), past the bound, or
/// on a file that is not memory-backed (tmpfs or hugetlbfs) disconnects the agent, as does a key before a keymap or
/// beyond the evdev range. A real keymap is accepted, and its keys reach the browser's focused window.
#[test]
fn virtual_keyboard_keymaps_are_checked_within_their_bounds() {
    let mut compositor = Compositor::start_with_agent();
    let mut browser = Client::connect(&compositor.browser_socket);
    let _shown = show_with_keymap(&mut browser);
    let (keymap, size) = browser.app.keymap.take().expect("the seat's keymap");
    let mut text = vec![0; size as usize];
    rustix::io::pread(&keymap, &mut text, 0).expect("read the seat's keymap");

    // The SIGBUS case: a keymap file shorter than its declared size; then a declared size past the bound.
    hostile(&mut compositor, agent, |c| {
        let fd = memfd(4096);
        write_at(&fd, &text[..4096], 0);
        c.virtual_keyboard().keymap(XKB_V1, fd.as_fd(), 128 * 1024);
    });
    hostile(&mut compositor, agent, |c| {
        let fd = memfd(1 << 20);
        write_at(&fd, &text, 0);
        c.virtual_keyboard().keymap(XKB_V1, fd.as_fd(), 1 << 20);
    });
    hostile(&mut compositor, agent, |c| {
        let (read, write) = rustix::pipe::pipe().expect("a pipe");
        let _ = rustix::io::write(&write, &text[..1024]);
        c.virtual_keyboard().keymap(XKB_V1, read.as_fd(), 1024);
    });
    hostile(&mut compositor, agent, |c| c.virtual_keyboard().key(0, 30, 1));
    hostile(&mut compositor, agent, |c| {
        let keyboard = c.virtual_keyboard();
        keyboard.keymap(XKB_V1, keymap.as_fd(), size);
        keyboard.key(0, 0x300, 1);
    });

    // A few hundred bytes whose compilation takes gigabytes (a key code near 2^28) or aborts libxkbcommon (a shift
    // level near 2^31): the compositor never compiles the agent's keymap, so neither costs it anything.
    let rss_before = compositor.rss_kib();
    for bomb in [
        "xkb_keymap { xkb_keycodes { <A> = 268435455; }; xkb_types { include \"complete\" }; \
         xkb_compat { include \"complete\" }; xkb_symbols { key <A> { [a] }; }; };",
        "xkb_keymap { xkb_keycodes { <A> = 9; }; xkb_types { type \"T\" { modifiers = Shift; \
         map[Shift] = 2000000000; }; }; xkb_compat { include \"complete\" }; \
         xkb_symbols { key <A> { type = \"T\", [a, b] }; }; };",
    ] {
        let mut agent_client = Client::connect(agent(&compositor));
        let fd = memfd(bomb.len());
        write_at(&fd, bomb.as_bytes(), 0);
        agent_client.virtual_keyboard().keymap(XKB_V1, fd.as_fd(), bomb.len() as u32);
        answered(&mut compositor, agent_client.sync(), "the agent was disconnected for a keymap it may send");
    }
    compositor.assert_alive();
    let grown = compositor.rss_kib().saturating_sub(rss_before);
    assert!(grown < 16 * 1024, "the agent's keymaps grew the compositor by {grown} KiB");

    agent_types_a(&compositor, &keymap, size);
    browser.wait(TIMEOUT, |app| app.keys == [(30, true), (30, false)]).expect("the keys reach the browser");
    serves_next(&mut compositor);
}

/// Client geometry at the ends of `i32` (damage, a window geometry offset, a subsurface position, the agent's capture
/// regions) is clamped instead of overflowing: these tests run the debug build, which checks every addition, so an
/// overflow would end the compositor.
#[test]
fn geometry_at_the_ends_of_i32_is_clamped() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, buffer) = client.window_with_buffer(64, 64);
    let child = client.surface();
    let subsurface = client.subcompositor.get_subsurface(&child, &window.surface, &client.qh, ());
    subsurface.set_position(i32::MAX, i32::MAX);
    child.attach(Some(&buffer), 0, 0);
    child.damage_buffer(i32::MAX, i32::MAX, i32::MAX, i32::MAX);
    child.commit();
    window.xdg_surface.set_window_geometry(i32::MIN, i32::MIN, 64, 64);
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(1, 0, i32::MAX, 1);
    window.surface.damage(i32::MAX, i32::MAX, i32::MAX, i32::MAX);
    let token = client.token();
    window.surface.frame(&client.qh, token);
    window.surface.commit();
    answered(
        &mut compositor,
        client.wait(TIMEOUT, |app| app.done.contains(&token)),
        "the extreme geometry was not composed",
    );

    let mut agent_client = Client::connect(agent(&compositor));
    for region in [(i32::MAX, 0, 100, 1), (0, i32::MAX, 1, i32::MAX), (i32::MIN, i32::MIN, i32::MAX, i32::MAX)] {
        agent_client.capture_region(region);
    }
    answered(&mut compositor, agent_client.sync(), "the agent's extreme capture regions were not answered");
    client.sync().expect("the browser stays connected");
    serves_next(&mut compositor);
}

/// A popup positioner's coordinates or sizes past the bound within which smithay can add them up in `i32` disconnect
/// the client before smithay places the popup (these tests run the debug build, which checks every addition); a popup
/// whose positioner is at the bound everywhere is accepted.
#[test]
fn popup_positioner_geometry_past_its_bound_disconnects() {
    let mut compositor = Compositor::start();
    let past: [fn(&XdgPositioner); 4] = [
        |p| p.set_anchor_rect(i32::MAX, 0, 2, 2),
        |p| p.set_offset(i32::MIN, 0),
        |p| p.set_size(MAX_POSITIONER_EXTENT + 1, 1),
        |p| p.set_anchor_rect(0, 0, 1, MAX_POSITIONER_EXTENT + 1),
    ];
    for set in past {
        hostile(&mut compositor, browser, |c| {
            let window = c.window().expect("a toplevel");
            let positioner = popup_positioner(c);
            set(&positioner);
            let surface = c.surface();
            let xdg_surface = c.wm_base.get_xdg_surface(&surface, &c.qh, ());
            xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &c.qh, ());
        });
    }

    let mut client = Client::connect(&compositor.browser_socket);
    let window = client.window().expect("a toplevel");
    let positioner = client.wm_base.create_positioner(&client.qh, ());
    let max = MAX_POSITIONER_EXTENT;
    positioner.set_size(max, max);
    positioner.set_anchor_rect(-max, max, max, max);
    positioner.set_offset(max, -max);
    positioner.set_constraint_adjustment(xdg_positioner::ConstraintAdjustment::all());
    let surface = client.surface();
    let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
    let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &client.qh, ());
    surface.commit();
    popup.reposition(&positioner, 1);
    answered(&mut compositor, client.sync(), "a positioner at the bound was refused");
    serves_next(&mut compositor);
}

/// Sends one line on the agent's injection socket and returns the answer.
fn inject(stream: &mut UnixStream, line: &str) -> String {
    stream.write_all(format!("{line}\n").as_bytes()).expect("write to the injection socket");
    answer(stream)
}

/// The injection socket's next answer, without its line end.
fn answer(stream: &mut UnixStream) -> String {
    let mut answer = Vec::new();
    let mut byte = [0u8; 1];
    while byte[0] != b'\n' {
        stream.read_exact(&mut byte).expect("read the injection answer");
        answer.push(byte[0]);
    }
    String::from_utf8(answer).expect("a text answer").trim_end().to_owned()
}

/// The longest `t` line the bound takes reaches its command (refused there, as no window shows), and a longer line is
/// answered with why before the connection closes, so the agent's tool call fails with a reason.
#[test]
fn an_injected_line_past_the_bound_is_answered_before_the_connection_closes() {
    let mut compositor = Compositor::start_with_agent();
    let mut bound = injection(&compositor);
    // With its line end, exactly the bound.
    let digits = "61".repeat((MAX_INJECT_LINE - "t chromium \n".len()) / 2);
    assert_eq!(inject(&mut bound, &format!("t chromium {digits}")), "err unknown-app-id");

    let mut past = injection(&compositor);
    // The connection may close before the whole line is written; its answer is read all the same.
    let _ = past.write_all(format!("t chromium {digits}61\n").as_bytes());
    let mut answer = String::new();
    past.read_to_string(&mut answer).expect("the answer, then the end");
    assert_eq!(answer, "err line-too-long\n");
    serves_next(&mut compositor);
}

/// Maps a toplevel with the app id the injection socket's `t` lines name, and shows it.
fn show_chromium(client: &mut Client) {
    let (w, h) = OUTPUT;
    let (window, _pool, buffer) = client.window_with_buffer(w, h);
    window.toplevel.set_app_id("chromium".into());
    client.show(&window.surface, &buffer, w, h).expect("the window is shown");
}

/// An injection connection past its hello. Typing a long text takes seconds in the debug build; a display that stops
/// answering fails the test instead of hanging it.
fn injection(compositor: &Compositor) -> UnixStream {
    let mut injection = UnixStream::connect(agent(compositor).with_file_name("inject")).expect("the injection socket");
    injection.set_read_timeout(Some(Duration::from_secs(60))).expect("a read timeout");
    injection.set_write_timeout(Some(Duration::from_secs(60))).expect("a write timeout");
    assert_eq!(inject(&mut injection, "cua-inject v1"), "cua-inject v1");
    injection
}

/// A drag as the driver sends it, each line on a connection of its own: the press at one point, the moves, and the
/// release at another reach the window. One whose driver ended before its release holds up no later drag, and a release
/// of a button nothing holds is refused, as that drag did not end there.
#[test]
fn an_injected_drag_reaches_the_window_and_one_cut_short_holds_up_no_other() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    show_chromium(&mut client);
    let send = |line: &str| inject(&mut injection(&compositor), line);
    let left = 272;
    for line in ["n 10 20", "p 10 20 272 1", "n 60 40", "n 110 60", "p 110 60 272 0"] {
        assert_eq!(send(line), "ok", "{line}");
    }
    assert_eq!(send("p 110 60 272 0"), "err button-not-held");
    // Cut short after its press, then a whole one.
    for line in ["p 30 30 272 1", "n 50 50", "p 70 70 272 1", "p 90 90 272 0"] {
        assert_eq!(send(line), "ok", "{line}");
    }
    for line in ["p 10 20 999 1", "p 10 20 272 2", "p nan 20 272 1", "n inf 0"] {
        assert_eq!(send(line), "err bad-args", "{line}");
    }
    client.wait(TIMEOUT, |app| app.buttons.len() >= 6).expect("the drags' buttons");
    client.sync().expect("the drags");
    let whole = [(left, true, 10.0, 20.0), (left, false, 110.0, 60.0)];
    let cut = [(left, true, 30.0, 30.0), (left, false, 50.0, 50.0)];
    let next = [(left, true, 70.0, 70.0), (left, false, 90.0, 90.0)];
    assert_eq!(client.app.buttons, [whole, cut, next].concat());
    serves_next(&mut compositor);
}

/// The gaps between `times`, in milliseconds.
fn gaps(times: &[u32]) -> Vec<u32> {
    times.windows(2).map(|pair| pair[1] - pair[0]).collect()
}

/// An agent's click comes as a person's: the pointer travels to it, rests, and holds the button for a moment, once per
/// click, and a scroll's notches come apart. A bot detector on the page sees nothing else of the hand.
#[test]
fn an_injected_click_travels_rests_and_holds_and_a_scroll_turns_notch_by_notch() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    show_chromium(&mut client);
    let mut injection = injection(&compositor);
    // The pointer is on the window first, so that every move after it is one the window sees.
    for line in ["d 5 5 1 272", "c root:7 w 205.5 150 2 272"] {
        assert_eq!(inject(&mut injection, line), "ok", "{line}");
    }
    client.sync().expect("the clicks");
    let (first, there) = (client.app.clicked[1], client.app.clicked[2]);
    assert_eq!(client.app.buttons[2..], [(272, true, 205.5, 150.0), (272, false, 205.5, 150.0)].repeat(2));
    let way: Vec<u32> = client.app.moved.iter().copied().filter(|&at| at > first).collect();
    assert!(way.len() >= 10, "{} moves on the way", way.len());
    assert!(way[way.len() - 1] - way[0] >= 100, "the way took {} ms", way[way.len() - 1] - way[0]);
    assert!(there - way[way.len() - 1] >= 85, "the pointer rested {} ms", there - way[way.len() - 1]);
    let [held, between, again] = gaps(&client.app.clicked[2..])[..] else { panic!("two clicks") };
    assert!(held >= 50 && again >= 50 && between >= 65, "held {held} and {again} ms, {between} ms between");

    // Notches on lines of their own, as the driver sends them, and on one, as the admin does: the window turns apart
    // either way, and a long scroll still ends in its bound.
    for _ in 0..4 {
        assert_eq!(inject(&mut injection, "e 205.5 150 0 15.0"), "ok");
    }
    assert_eq!(inject(&mut injection, "s root:7 w 205.5 150 4 0 15.0"), "ok");
    client.sync().expect("the notches");
    assert_eq!(client.app.turned.len(), 8);
    assert!(gaps(&client.app.turned).iter().all(|gap| (20..1000).contains(gap)), "{:?}", client.app.turned);
    let began = Instant::now();
    assert_eq!(inject(&mut injection, "s root:7 w 205.5 150 150 0 15.0"), "ok");
    assert!(began.elapsed() < Duration::from_secs(5), "150 notches took {:?}", began.elapsed());
    client.sync().expect("the long scroll");
    assert_eq!(client.app.turned.len(), 158);
    serves_next(&mut compositor);
}

/// An agent's short text comes key by key, with a real Shift, and its shortcut holds its keys.
#[test]
fn an_injected_text_is_typed_key_by_key_with_a_real_shift() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    show_chromium(&mut client);
    let _keyboard = client.keyboard();
    client.wait(TIMEOUT, |app| app.keymap.is_some()).expect("the seat's keymap");
    let mut injection = injection(&compositor);
    // "aBa"
    assert_eq!(inject(&mut injection, "t chromium 614261"), "ok");
    client.sync().expect("the text");
    let key = |code| [(code, true), (code, false)];
    let shifted = [(42, true), (48, true), (48, false), (42, false)];
    assert_eq!(client.app.keys, [&key(30)[..], &shifted, &key(30)].concat());
    for (pair, gap) in client.app.keys.windows(2).zip(gaps(&client.app.keyed)) {
        // Between keys and while one is down; Shift lets go right behind its key.
        let least = if pair == [(48, false), (42, false)] { 8 } else { 18 };
        assert!(gap >= least, "{pair:?} came {gap} ms apart");
    }
    (client.app.keys, client.app.keyed) = Default::default();
    assert_eq!(inject(&mut injection, "h chromium ctrl,shift t"), "ok");
    client.sync().expect("the shortcut");
    assert_eq!(client.app.keys, [(29, true), (42, true), (20, true), (20, false), (42, false), (29, false)]);
    assert!(gaps(&client.app.keyed).iter().all(|&gap| gap >= 8), "{:?}", client.app.keyed);
    serves_next(&mut compositor);
}

/// A person taking control stops what the agent's hand has under way at once, whatever is left of it: the admin says so
/// (`z`) before it waits for the agent's call to end. The text's line is refused, no key stays down, and only the
/// admin's link may say it.
#[test]
fn a_text_under_way_stops_at_once_when_a_person_takes_control() {
    use display_protocol::frame::Link;
    let options = Options { agent_uid: Some(current_uid()), stream: true, ..Options::default() };
    let mut compositor = Compositor::start_with(options);
    let mut client = Client::connect(&compositor.browser_socket);
    show_chromium(&mut client);
    let _keyboard = client.keyboard();
    client.wait(TIMEOUT, |app| app.keymap.is_some()).expect("the seat's keymap");
    let mut injection = injection(&compositor);
    assert_eq!(inject(&mut injection, "z"), "err unknown-command");
    let began = Instant::now();
    // 200 capitals take their typist about 12 s.
    injection.write_all(format!("t chromium {}\n", "41".repeat(200)).as_bytes()).expect("the text");
    client.wait(TIMEOUT, |app| app.keys.len() >= 10).expect("the first keys");
    let admin = compositor.stream_socket.clone().expect("a stream socket");
    // A connection a line, as the admin's are.
    let stop = || {
        let mut link = connect_socket(&admin);
        link.write_all(&Link::Inject { line: "z".into() }.encode()).expect("the admin's line");
        link
    };
    let _first = stop();
    assert_eq!(answer(&mut injection), "err control-held");
    assert!(began.elapsed() < Duration::from_secs(6), "stopped after {:?}", began.elapsed());
    client.sync().expect("the keys");
    let keys = client.app.keys.clone();
    for code in [30, 42] {
        let of = |pressed| keys.iter().filter(|&&key| key == (code, pressed)).count();
        assert_eq!(of(true), of(false), "key {code} was let go");
    }
    assert!(keys.len() < 400, "the rest of the text is not typed");
    // What its call sends next is refused too, until a moment without another word from the admin: nobody took control
    // in the end, and the agent goes on.
    assert_eq!(inject(&mut injection, "t chromium 61"), "err control-held");
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(inject(&mut injection, "t chromium 61"), "ok");
    client.sync().expect("the next text");
    assert_eq!(client.app.keys[keys.len()..], [(30, true), (30, false)]);

    // A click stopped on its way presses nothing where it stopped: the driver sends its press whatever its move's answer.
    let _pointer = client.pointer();
    client.sync().expect("the pointer");
    assert_eq!(inject(&mut injection, "d 5 5 1 272"), "ok");
    (&injection).write_all(b"m root:7 0 900 600\nb root:7 0 272 1\nb root:7 0 272 0\n").expect("a click's lines");
    std::thread::sleep(Duration::from_millis(150));
    let _second = stop();
    let answers = [answer(&mut injection), answer(&mut injection), answer(&mut injection)];
    assert_eq!(answers, ["err control-held"; 3]);
    client.sync().expect("the click");
    assert_eq!(client.app.buttons.len(), 2, "the first click alone: {:?}", client.app.buttons);
    serves_next(&mut compositor);
}

/// A text of exactly its bound is typed into the window named, and one character more is refused before any key, so the
/// agent's tool call fails at once instead of after the driver's wait, with nothing typed for a retry to repeat. The
/// line bound takes the longest such text, as the first line shows.
#[test]
fn an_injected_text_past_its_bound_is_refused_before_any_key() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    show_chromium(&mut client);
    let mut injection = injection(&compositor);
    // The answer comes only once the text's last key is in. The window has no keyboard yet: reading 262,144 key events
    // as fast as they come would fail the test whenever other tests hold the machine.
    assert_eq!(inject(&mut injection, &format!("t chromium {}", "61".repeat(MAX_INJECT_TEXT))), "ok");
    let _keyboard = client.keyboard();
    client.wait(TIMEOUT, |app| app.keymap.is_some()).expect("the seat's keymap");
    let past = format!("t chromium {}", "61".repeat(MAX_INJECT_TEXT + 1));
    assert_eq!(inject(&mut injection, &past), "err text-too-long");
    // The keys of a text typed next are the only ones the window gets.
    assert_eq!(inject(&mut injection, "t chromium 61"), "ok");
    client.wait(TIMEOUT, |app| !app.keys.is_empty()).expect("the next text's keys");
    client.sync().expect("the keys typed");
    assert_eq!(client.app.keys, [(30, true), (30, false)]);
    serves_next(&mut compositor);
}

/// A shown Chromium window with the seat's keyboard and keymap, and a text at its bound for the agent to type there:
/// the compositor, the window's client and keyboard, an injection connection, and the text and its hex. The text is the
/// top letter row, whose keys are 16 to 25 in order, so the order of the keys shows.
fn long_text() -> (Compositor, Client, WlKeyboard, UnixStream, String, String) {
    let compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    show_chromium(&mut client);
    let keyboard = client.keyboard();
    client.wait(TIMEOUT, |app| app.keymap.is_some()).expect("the seat's keymap");
    let injection = injection(&compositor);
    let text = "qwertyuiop".repeat(MAX_INJECT_TEXT / 10);
    let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    (compositor, client, keyboard, injection, text, hex)
}

/// The key events of the first `chars` characters of a [`long_text`].
fn top_row_keys(chars: usize) -> Vec<(u32, bool)> {
    (0..chars as u32).flat_map(|i| [(16 + i % 10, true), (16 + i % 10, false)]).collect()
}

/// The window stays connected and got the start of `text`, in order, but not all of it.
fn assert_typed_prefix(client: &mut Client, text: &str) {
    client.sync().expect("the window stays connected");
    let typed = client.app.keys.len();
    assert!(typed > 0 && typed < 2 * text.len(), "{typed} keys of a text dropped");
    assert!(client.app.keys == top_row_keys(typed / 2), "the keys came out of order or changed");
}

/// A window that stops reading its events for a moment while a text at its bound is typed (a browser's garbage
/// collection, a busy page) stays connected: the display waits for it to catch up instead of letting its unread keys
/// pass their bound, and it gets every key, in order, before the text is answered.
#[test]
fn a_window_that_pauses_reading_while_a_long_text_is_typed_gets_every_key() {
    let (mut compositor, mut client, _keyboard, mut injection, text, hex) = long_text();
    // The line is in once the write returns, and the display starts typing it at once; the window reads nothing for
    // twice the pause that disconnected Chromium.
    injection.write_all(format!("t chromium {hex}\n").as_bytes()).expect("the text");
    std::thread::sleep(Duration::from_millis(300));
    let expected = top_row_keys(text.len());
    client.wait(Duration::from_secs(60), |app| app.keys.len() >= expected.len()).unwrap_or_else(|why| {
        panic!("{why} after {} of {} keys\n{}", client.app.keys.len(), expected.len(), compositor.log())
    });
    assert_eq!(answer(&mut injection), "ok");
    client.sync().expect("the window stays connected");
    assert!(client.app.keys == expected, "the keys came out of order or changed");
    serves_next(&mut compositor);
}

/// A window that stops reading for good while a long text is typed (a hung browser) is not disconnected either: the
/// text is dropped once it waited long enough, the agent's line is refused with why, well within the pinned driver's
/// wait, and the window gets the start of the text, in order, once it reads again.
#[test]
fn a_window_that_stops_reading_while_a_long_text_is_typed_has_the_text_refused() {
    let (mut compositor, mut client, _keyboard, mut injection, text, hex) = long_text();
    let started = Instant::now();
    assert_eq!(inject(&mut injection, &format!("t chromium {hex}")), "err target-not-reading");
    let waited = started.elapsed();
    assert!(waited < Duration::from_secs(5), "the refusal took {waited:?}");
    assert_typed_prefix(&mut client, &text);
    serves_next(&mut compositor);
}

/// A window that pauses again and again while a long text is typed, each pause well short of the wait that drops a
/// text, has the text dropped once the pauses add up to it: the answer never waits past the pinned driver's wait for a
/// window that keeps pausing. The window stays connected and gets the text's start, in order.
#[test]
fn a_window_that_keeps_pausing_while_a_long_text_is_typed_has_the_text_refused() {
    let (mut compositor, mut client, _keyboard, mut injection, text, hex) = long_text();
    injection.write_all(format!("t chromium {hex}\n").as_bytes()).expect("the text");
    injection.set_nonblocking(true).expect("a non-blocking injection socket");
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut answer = Vec::new();
    while !answer.ends_with(b"\n") {
        assert!(Instant::now() < deadline, "no answer to the text");
        // 800 ms unread, then a moment of reading.
        std::thread::sleep(Duration::from_millis(800));
        client.read_events(Duration::from_millis(50)).expect("the window stays connected");
        let mut chunk = [0u8; 64];
        match injection.read(&mut chunk) {
            Ok(n) => answer.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(e) => panic!("the text's answer: {e}"),
        }
    }
    assert_eq!(answer, b"err target-not-reading\n");
    assert_typed_prefix(&mut client, &text);
    serves_next(&mut compositor);
}

/// A busy page (a rich-text editor) that pauses for half a second several times while reading a mid-sized text, never
/// stopping long enough to stall at once, is waited for while its line has time left: every key arrives in order,
/// while a text whose window stops reading for good still fails after one stall. (How long a text waits is decided
/// by the clock, which `may_wait`'s own test holds without one.)
#[test]
fn a_window_that_reads_a_shorter_text_steadily_within_the_typing_budget_gets_every_key() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    show_chromium(&mut client);
    let _keyboard = client.keyboard();
    client.wait(TIMEOUT, |app| app.keymap.is_some()).expect("the seat's keymap");
    let mut injection = injection(&compositor);
    let text = "qwertyuiop".repeat(1_800);
    let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    let expected = top_row_keys(text.len());

    injection.write_all(format!("t chromium {hex}\n").as_bytes()).expect("the text");
    // Five 500 ms pauses (2.5 s in all: more than the 2 s one stall may take, well within the line's 4.5 s).
    for _ in 0..5 {
        std::thread::sleep(Duration::from_millis(500));
        client.read_events(Duration::from_millis(20)).expect("the window stays connected");
    }
    client.wait(Duration::from_secs(30), |app| app.keys.len() >= expected.len()).unwrap_or_else(|why| {
        panic!("{why} after {} of {} keys\n{}", client.app.keys.len(), expected.len(), compositor.log())
    });
    assert_eq!(answer(&mut injection), "ok");
    client.sync().expect("the window stays connected");
    assert!(client.app.keys == expected, "got {} of {} keys", client.app.keys.len(), expected.len());

    // A text whose window stops reading altogether still fails after one stall rather than its line's whole time.
    client.app.keys.clear();
    let started = Instant::now();
    assert_eq!(inject(&mut injection, &format!("t chromium {hex}")), "err target-not-reading");
    let waited = started.elapsed();
    assert!(waited < Duration::from_millis(4200), "a single stall took {waited:?}");
    assert_typed_prefix(&mut client, &text);
    serves_next(&mut compositor);
}

/// A cursor surface whose resize crosses the client's pixel bound, in the same requests that set it as the cursor and
/// gave it its first pixels: the client is disconnected, and the frame that reads the cursor does not bring the
/// compositor down.
#[test]
fn a_cursor_resized_past_the_pixel_bound_disconnects() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let pointer = client.pointer();
    let (window, pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    // The pointer enters the window, so the client may set its cursor.
    let mut injection = injection(&compositor);
    assert_eq!(inject(&mut injection, "d 100 100 1 272"), "ok");
    client.wait(TIMEOUT, |app| app.pointer_enter.is_some()).expect("the pointer enters the window");
    let serial = client.app.pointer_enter.expect("an enter serial");

    // Surfaces without a role hold the client's pixel copies up to 32x32 pixels short of its bound: the window, six
    // more outputs, and 320x236 + 16x16 pixels.
    let mut sizes = vec![(w, h); MAX_PIXEL_OUTPUTS as usize - 2];
    sizes.extend([(320, 236), (16, 16)]);
    assert_eq!(sizes.iter().map(|(sw, sh)| sw * sh).sum::<i32>() + w * h + 32 * 32, MAX_PIXEL_OUTPUTS * w * h);
    let mut held = Vec::new();
    for (sw, sh) in sizes {
        let surface = client.surface();
        let buffer = client.buffer(&pool, 0, sw, sh, sw * 4);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, sw, sh);
        surface.commit();
        held.push((surface, buffer));
    }
    client.sync().expect("pixel copies up to the bound are accepted");

    // In one batch, before any frame: the cursor, its first 32x32 pixels (exactly the bound), then 33x32 (past it).
    let cursor = client.surface();
    let fits = client.buffer(&pool, 0, 32, 32, 32 * 4);
    let past = client.buffer(&pool, 0, 33, 32, 33 * 4);
    pointer.set_cursor(serial, Some(&cursor), 0, 0);
    cursor.attach(Some(&fits), 0, 0);
    cursor.damage_buffer(0, 0, 32, 32);
    cursor.commit();
    cursor.attach(Some(&past), 0, 0);
    cursor.commit();
    let why = client.expect_disconnect(TIMEOUT);
    eprintln!("disconnected: {why}");
    // The frame that follows reads the cursor.
    std::thread::sleep(Duration::from_millis(200));
    serves_next(&mut compositor);
}

/// A surface outside the scene (it has no role, so it is never drawn) that changes size at every commit, or unmaps
/// and maps again: what the compositor keeps of the surface's changes to recompose stays bounded however many come.
#[test]
fn size_changes_of_a_surface_that_is_never_drawn_stay_bounded() {
    let flood = |unmap: bool| {
        list_flood(|c| {
            let surface = c.surface();
            let pool = c.pool(4096);
            let one = c.buffer(&pool, 0, 1, 1, 4).id().protocol_id();
            let two = if unmap { 0 } else { c.buffer(&pool, 0, 2, 1, 8).id().protocol_id() };
            let s = surface.id().protocol_id();
            [request(s, 1, &[one, 0, 0]), request(s, 6, &[]), request(s, 1, &[two, 0, 0]), request(s, 6, &[])].concat()
        })
    };
    let cases = [("resize", flood(false)), ("unmap", flood(true))];
    for (case, (sent, closed, grown)) in cases {
        eprintln!("{case} flood: {sent} pairs of commits, closed {closed}, RSS +{grown} KiB");
        assert!(sent >= 10_000 && !closed, "the {case} flood is valid however much of it comes");
        // Kept per commit, 16 bytes each would be over a megabyte by now.
        assert!(grown < 512, "the {case} flood grew the compositor by {grown} KiB");
    }
}

/// A positioner every popup of these tests uses.
fn popup_positioner(c: &mut Client) -> XdgPositioner {
    let positioner = c.wm_base.create_positioner(&c.qh, ());
    positioner.set_size(10, 10);
    positioner.set_anchor_rect(0, 0, 1, 1);
    positioner
}

/// A popup's chain of parents is checked whenever it is placed: a popup that is its own parent (smithay walks the
/// chain to its root, which a cycle never reaches), whose parent has no role yet (it could become a popup later and
/// lengthen the chain), or whose parent's surface was destroyed (smithay keeps that parent's role and placement, so
/// chains through dead surfaces would grow past every surface bound), disconnects the client. A popup of a popup is
/// placed.
#[test]
fn popups_on_a_dead_or_cyclic_parent_disconnect() {
    let mut compositor = Compositor::start();
    hostile(&mut compositor, browser, |c| {
        let positioner = popup_positioner(c);
        let surface = c.surface();
        let xdg_surface = c.wm_base.get_xdg_surface(&surface, &c.qh, ());
        xdg_surface.get_popup(Some(&xdg_surface), &positioner, &c.qh, ());
    });
    hostile(&mut compositor, browser, |c| {
        let window = c.window().expect("a toplevel");
        let positioner = popup_positioner(c);
        let first = c.surface();
        let first_xdg = c.wm_base.get_xdg_surface(&first, &c.qh, ());
        let _first_popup = first_xdg.get_popup(Some(&window.xdg_surface), &positioner, &c.qh, ());
        first.commit();
        c.sync().expect("the first popup is accepted");
        // Its surface goes, its xdg objects stay; the next popup is created in a later turn.
        first.destroy();
        c.sync().expect("smithay accepts the surface's destruction");
        let second = c.surface();
        let second_xdg = c.wm_base.get_xdg_surface(&second, &c.qh, ());
        second_xdg.get_popup(Some(&first_xdg), &positioner, &c.qh, ());
    });
    hostile(&mut compositor, browser, |c| {
        let positioner = popup_positioner(c);
        let unmade = c.surface();
        let unmade_xdg = c.wm_base.get_xdg_surface(&unmade, &c.qh, ());
        let surface = c.surface();
        let xdg_surface = c.wm_base.get_xdg_surface(&surface, &c.qh, ());
        xdg_surface.get_popup(Some(&unmade_xdg), &positioner, &c.qh, ());
    });
    // Every one came from the check of the chain, not from another.
    let log = compositor.log();
    let reason = "message: \"a popup on a destroyed or unmade parent, or past the popup depth bound\"";
    assert_eq!(log.matches(reason).count(), 3, "{log}");

    let mut client = Client::connect(&compositor.browser_socket);
    let window = client.window().expect("a toplevel");
    let positioner = popup_positioner(&mut client);
    let mut parent = window.xdg_surface.clone();
    let mut popups = Vec::new();
    for _ in 0..3 {
        let surface = client.surface();
        let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
        popups.push(xdg_surface.get_popup(Some(&parent), &positioner, &client.qh, ()));
        surface.commit();
        parent = xdg_surface;
    }
    answered(&mut compositor, client.sync(), "popups of popups were refused");
    serves_next(&mut compositor);
}

/// The agent's virtual pointer presses only mouse buttons: smithay tracks every code it is sent as held, before the
/// compositor filters them, so a code outside `BTN_LEFT..=BTN_TASK` disconnects the agent before smithay sees it.
/// Every mouse button is accepted.
#[test]
fn virtual_pointer_buttons_outside_the_mouse_range_disconnect() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    const BTN_TASK: u32 = 0x117;
    let mut compositor = Compositor::start_with_agent();
    for (code, state) in [(0, ButtonState::Pressed), (BTN_LEFT - 1, ButtonState::Pressed)]
        .into_iter()
        .chain([(BTN_TASK + 1, ButtonState::Pressed), (u32::MAX, ButtonState::Released)])
    {
        hostile(&mut compositor, agent, |c| c.virtual_pointer().button(0, code, state));
    }
    let mut agent_client = Client::connect(agent(&compositor));
    let pointer = agent_client.virtual_pointer();
    for code in BTN_LEFT..=BTN_TASK {
        pointer.button(0, code, ButtonState::Pressed);
        pointer.button(1, code, ButtonState::Released);
        pointer.frame();
    }
    agent_client.sync().expect("every mouse button is accepted");
    serves_next(&mut compositor);
}

/// The agent's screencopy, flooded with captures of the whole output into one buffer: copies are made at the
/// compositions, one at a time, so a person's client keeps getting answers promptly, and a later capture still gets
/// its copy.
#[test]
fn a_screencopy_flood_keeps_the_compositor_responsive() {
    let (w, h) = (1920, 1080);
    let mut compositor =
        Compositor::start_with(Options { output: (w, h), agent_uid: Some(current_uid()), ..Options::default() });
    let mut probe = Probe::new(&compositor);
    let mut flood = Client::connect(agent(&compositor));
    let (output, manager) = flood.screencopy(1);
    let (_pool, buffer) = flood.buffer_with_pool(w, h);
    // A frame id the client library frees and then never allocates again: the flood captures, copies, and destroys
    // under it, over and over.
    let first = manager.capture_output(0, &output, &flood.qh, ());
    let frame = first.id().protocol_id();
    first.destroy();
    flood.sync().expect("the flood's objects are created, and the frame id freed");
    let (m, o, b) = (manager.id().protocol_id(), output.id().protocol_id(), buffer.id().protocol_id());
    let copy = [request(m, 0, &[frame, 0, o]), request(frame, 0, &[b]), request(frame, 1, &[])].concat();

    let flood = move || (raw_flood(flood.conn.as_fd(), FLOOD, |chunk| chunk.extend(copy.repeat(1024))), flood);
    let (((sent, error), _), (syncs, slowest)) = during(flood, |flooding| probe.syncs_while(flooding));
    eprintln!(
        "screencopy flood at {w}x{h}: {} captures in {FLOOD:?} (ended by {error:?}); {syncs} probe syncs, slowest \
         {slowest:?}",
        sent / 40
    );
    assert!(error.is_none(), "the flood was disconnected: {error:?}\n{}", compositor.log());
    assert!(syncs >= 10, "the probe ran during the flood ({syncs} syncs)");
    assert!(slowest < Duration::from_millis(250), "a probe sync waited {slowest:?} during the flood");

    let mut agent_client = Client::connect(agent(&compositor));
    let (_pool, buffer) = agent_client.buffer_with_pool(w, h);
    let frame = agent_client.capture_region((0, 0, w, h));
    agent_client.sync().expect("the capture is answered");
    frame.copy(&buffer);
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 1).expect("the copy is made");
    serves_next(&mut compositor);
}

/// The agent's copy with damage is made once its region changed since its manager's last copy, and tells where: the
/// manager's first copy sees everything changed, a change elsewhere on the output leaves the next one waiting, and a
/// change in its region makes it.
#[test]
fn a_screencopy_with_damage_waits_for_its_region_to_change() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");
    let mut redraw = |damage| {
        let token = client.present(&window.surface, &whole, damage);
        client.wait(TIMEOUT, |app| app.done.contains(&token)).expect("the redraw is composed");
    };

    let mut agent_client = Client::connect(agent(&compositor));
    let (output, manager) = agent_client.screencopy(2);
    let (_pool, buffer) = agent_client.buffer_with_pool(20, 20);
    let capture = |agent_client: &mut Client| {
        manager.capture_output_region(0, &output, 100, 100, 20, 20, &agent_client.qh, ()).copy_with_damage(&buffer);
    };

    capture(&mut agent_client);
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 1).expect("the manager's first copy is made");
    assert_eq!(agent_client.app.copies_damage, [(0, 0, 20, 20)], "the first copy sees everything changed");

    capture(&mut agent_client);
    agent_client.sync().expect("the second capture is answered");
    redraw((0, 0, 10, 10));
    agent_client.sync().expect("the agent hears of the composition");
    assert_eq!(agent_client.app.copies_ready, 1, "a copy with damage waits while its region is unchanged");

    redraw((110, 95, 20, 10));
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 2).expect("a change in its region makes the copy");
    let damage = &agent_client.app.copies_damage[1..];
    let covers =
        |(x, y)| damage.iter().any(|&(dx, dy, dw, dh)| (dx..dx + dw).contains(&x) && (dy..dy + dh).contains(&y));
    assert!(damage.iter().all(|&(x, y, dw, dh)| x + dw <= 20 && y + dh <= 20), "{damage:?} lies in the buffer");
    assert!((10..20).all(|x| (0..5).all(|y| covers((x, y)))), "{damage:?} covers the change in the region");
    serves_next(&mut compositor);
}

/// A frame outlives its manager: the copy with damage it asked for before the manager was destroyed is still made
/// once its region changes.
#[test]
fn a_screencopy_with_damage_outlives_its_manager() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let (output, manager) = agent_client.screencopy(2);
    let (_pool, buffer) = agent_client.buffer_with_pool(20, 20);
    manager.capture_output_region(0, &output, 100, 100, 20, 20, &agent_client.qh, ()).copy_with_damage(&buffer);
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 1).expect("the manager's first copy is made");

    manager.capture_output_region(0, &output, 100, 100, 20, 20, &agent_client.qh, ()).copy_with_damage(&buffer);
    manager.destroy();
    agent_client.sync().expect("the capture is asked for and its manager destroyed");
    let token = client.present(&window.surface, &whole, (105, 105, 5, 5));
    client.wait(TIMEOUT, |app| app.done.contains(&token)).expect("the redraw is composed");
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 2).expect("a change in its region makes the copy");
    serves_next(&mut compositor);
}

/// The agent's copy that overlays the cursor shows the window's cursor image at the pointer, by its hotspot and the
/// copy's origin; a copy without it, made after, shows the window alone, as viewers' framebuffer still holds it. The
/// cursor's buffer offset moves its hotspot against it, and once its surface is destroyed, a copy overlays the image no
/// more.
#[test]
fn a_screencopy_overlays_the_cursor_only_on_its_own_pixels() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let pointer = client.pointer();
    let (window, _pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let virtual_pointer = agent_client.virtual_pointer();
    virtual_pointer.motion_absolute(0, 110, 110, w as u32, h as u32);
    virtual_pointer.frame();
    agent_client.sync().expect("the agent's motion");
    client.wait(TIMEOUT, |app| app.pointer_enter.is_some()).expect("the pointer enters the window");
    // A white 4x4 cursor, its hotspot at (1, 1): it covers the output from (109, 109) to (112, 112).
    let cursor = client.surface();
    let (cursor_pool, cursor_buffer) = client.buffer_with_pool(4, 4);
    write_at(&cursor_pool.fd, &[0xff; 4 * 4 * 4], 0);
    pointer.set_cursor(client.app.pointer_enter.expect("an enter serial"), Some(&cursor), 1, 1);
    cursor.attach(Some(&cursor_buffer), 0, 0);
    cursor.damage_buffer(0, 0, 4, 4);
    cursor.commit();
    client.sync().expect("the cursor is set");

    let (output, manager) = agent_client.screencopy(1);
    let (pool, buffer) = agent_client.buffer_with_pool(20, 20);
    let mut capture = |overlay_cursor: i32| {
        manager.capture_output_region(overlay_cursor, &output, 100, 100, 20, 20, &agent_client.qh, ()).copy(&buffer);
        let made = agent_client.app.copies_ready + 1;
        agent_client.wait(TIMEOUT, |app| app.copies_ready == made).expect("the copy is made");
        let mut bytes = [0; 20 * 20 * 4];
        assert_eq!(rustix::io::pread(&pool.fd, &mut bytes, 0).expect("the copy's pixels"), bytes.len());
        let white = |x: usize, y: usize| bytes[(y * 20 + x) * 4..][..3] == [0xff; 3];
        (0..20).flat_map(|y| (0..20).map(move |x| (x, y))).filter(|&(x, y)| white(x, y)).collect::<Vec<_>>()
    };

    let cursor_at: Vec<_> = (9..13).flat_map(|y| (9..13).map(move |x| (x, y))).collect();
    assert_eq!(capture(1), cursor_at, "the cursor is overlaid at the pointer, by its hotspot");
    assert_eq!(capture(0), [], "the copy without the cursor shows the window alone");
    // Its buffer offset by (1, 1), its hotspot is (0, 0): it covers the output from (110, 110) to (113, 113).
    cursor.offset(1, 1);
    cursor.commit();
    client.sync().expect("the cursor's buffer is offset");
    let offset_at: Vec<_> = (10..14).flat_map(|y| (10..14).map(move |x| (x, y))).collect();
    assert_eq!(capture(1), offset_at, "the buffer's offset moves the hotspot against it");
    cursor.destroy();
    client.sync().expect("the cursor's surface is destroyed");
    assert_ne!(capture(1), offset_at, "the destroyed cursor's image is overlaid no more");
    serves_next(&mut compositor);
}

/// Where no surface is, the output shows its background (the brand's wash, away from the logo in its middle), and a
/// window's translucent pixels are blended over it, as the agent's copy sees them; a window that declares itself opaque
/// whole (as Chromium's do) is drawn as opaque, whatever its pixels' alpha.
#[test]
fn a_translucent_window_is_drawn_over_the_background() {
    let mut compositor = Compositor::start_with_agent();
    let mut client = Client::connect(&compositor.browser_socket);
    let window = client.window().expect("a toplevel");
    // Its top half opaque red, its bottom half half-transparent black (premultiplied ARGB).
    let pool = client.pool(100 * 100 * 4);
    let buffer = pool.pool.create_buffer(0, 100, 100, 400, wl_shm::Format::Argb8888, &client.qh, ());
    let pixels: Vec<u8> =
        (0..100 * 100).flat_map(|i| if i < 50 * 100 { 0xffff_0000u32 } else { 0x8000_0000 }.to_le_bytes()).collect();
    write_at(&pool.fd, &pixels, 0);
    client.show(&window.surface, &buffer, 100, 100).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let (output, manager) = agent_client.screencopy(1);
    let (copy, copy_buffer) = agent_client.buffer_with_pool(120, 120);
    // The copy's pixel at `(x, y)`: XRGB8888, little-endian, so blue, green, red.
    let mut capture = |made: usize| {
        manager.capture_output_region(0, &output, 0, 0, 120, 120, &agent_client.qh, ()).copy(&copy_buffer);
        agent_client.wait(TIMEOUT, |app| app.copies_ready == made).expect("the copy is made");
        let mut bytes = vec![0; 120 * 120 * 4];
        assert_eq!(rustix::io::pread(&copy.fd, &mut bytes, 0).expect("the copy's pixels"), bytes.len());
        move |x: usize, y: usize| [bytes[(y * 120 + x) * 4 + 2], bytes[(y * 120 + x) * 4 + 1], bytes[(y * 120 + x) * 4]]
    };
    let at = capture(1);
    let wash = [0xf3, 0xf6, 0xfb];
    assert_eq!(at(10, 10), [0xff, 0, 0], "the opaque half");
    assert_eq!(at(10, 60), wash.map(|c| ((u32::from(c) * 127 + 127) / 255) as u8), "the translucent half");
    assert_eq!(at(110, 10), wash, "beside the window");
    assert_eq!(at(10, 110), wash, "below the window");

    let region = client.compositor.create_region(&client.qh, ());
    region.add(0, 0, 100, 100);
    window.surface.set_opaque_region(Some(&region));
    client.show(&window.surface, &buffer, 100, 100).expect("the window is shown opaque");
    let at = capture(2);
    assert_eq!(at(10, 60), [0, 0, 0], "the half declared opaque");
    assert_eq!(at(110, 10), wash, "beside the window");
    serves_next(&mut compositor);
}

/// The agent's copy with damage that overlays the cursor is made once the pointer moves, over an unchanged window.
#[test]
fn a_screencopy_with_damage_overlaying_the_cursor_is_made_when_the_pointer_moves() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let virtual_pointer = agent_client.virtual_pointer();
    let (output, manager) = agent_client.screencopy(2);
    let (_pool, buffer) = agent_client.buffer_with_pool(20, 20);
    let capture = |agent_client: &mut Client| {
        manager.capture_output_region(1, &output, 100, 100, 20, 20, &agent_client.qh, ()).copy_with_damage(&buffer);
    };
    let move_to = |agent_client: &mut Client, at: u32| {
        virtual_pointer.motion_absolute(0, at, at, w as u32, h as u32);
        virtual_pointer.frame();
        agent_client.sync().expect("the agent's motion");
    };

    move_to(&mut agent_client, 105);
    capture(&mut agent_client);
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 1).expect("the manager's first copy is made");

    capture(&mut agent_client);
    agent_client.sync().expect("the second capture is answered");
    agent_client.sync().expect("the agent hears of any composition");
    assert_eq!(agent_client.app.copies_ready, 1, "a copy with damage waits while nothing it shows changed");

    move_to(&mut agent_client, 110);
    agent_client.wait(TIMEOUT, |app| app.copies_ready == 2).expect("the pointer's move makes the copy");
    serves_next(&mut compositor);
}

/// A buffer attached again, with more damage, before the frame that reads it is released once, by that frame.
#[test]
fn a_buffer_attached_again_while_pending_is_released_once() {
    let mut compositor = Compositor::start();
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, buffer) = client.window_with_buffer(64, 64);
    client.show(&window.surface, &buffer, 64, 64).expect("the first frame");
    client.sync().expect("the first frame's release");
    assert_eq!(client.app.releases, 1, "the first frame released its buffer");
    // Both commits in one batch, so the compositor takes them before its next frame.
    window.surface.attach(Some(&buffer), 0, 0);
    window.surface.damage_buffer(0, 0, 8, 8);
    window.surface.commit();
    client.show(&window.surface, &buffer, 64, 64).expect("the second frame");
    client.sync().expect("the second frame's release");
    assert_eq!(client.app.releases, 2, "the buffer attached twice was released once");
    serves_next(&mut compositor);
}

/// A surface takes the pointer only within its input region: a subsurface with an empty one (as Chromium gives its
/// subsurfaces and tooltips) lets it through to its parent, at the parent's own coordinates, and one whose region is
/// its left half takes it only there.
#[test]
fn the_pointer_goes_through_a_subsurface_outside_its_input_region() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    let (window, pool, whole) = client.window_with_buffer(w, h);
    let empty = client.compositor.create_region(&client.qh, ());
    let left_half = client.compositor.create_region(&client.qh, ());
    left_half.add(0, 0, 50, 100);
    // Two 100x100 subsurfaces, at (50, 50) and (200, 50).
    let mut children = Vec::new();
    for (x, region) in [(50, &empty), (200, &left_half)] {
        let surface = client.surface();
        let subsurface = client.subcompositor.get_subsurface(&surface, &window.surface, &client.qh, ());
        subsurface.set_position(x, 50);
        surface.set_input_region(Some(region));
        let buffer = client.buffer(&pool, 0, 100, 100, 400);
        surface.attach(Some(&buffer), 0, 0);
        surface.damage_buffer(0, 0, 100, 100);
        surface.commit();
        children.push((surface, subsurface, buffer));
    }
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let pointer = agent_client.virtual_pointer();
    let root = window.surface.id().protocol_id();
    let right = children[1].0.id().protocol_id();
    // Over the first subsurface, over each half of the second, then over the first again.
    for (x, y, expected) in [
        (100, 100, (root, 100.0, 100.0)),
        (220, 60, (right, 20.0, 10.0)),
        (280, 60, (root, 280.0, 60.0)),
        (60, 140, (root, 60.0, 140.0)),
    ] {
        pointer.motion_absolute(0, x, y, w as u32, h as u32);
        pointer.frame();
        agent_client.sync().expect("the agent's motion");
        client.wait(TIMEOUT, |app| app.pointer_at == Some(expected)).unwrap_or_else(|why| {
            panic!("at ({x}, {y}) the pointer is on {:?}, not {expected:?}: {why}", client.app.pointer_at)
        });
    }
    serves_next(&mut compositor);
}

/// The agent's pointer on a popup, which then goes with no motion after it: the compositor, the browser's client and
/// the agent's, the agent's pointer (at (25, 25)), and the window under it now.
fn agent_on_a_popup_gone() -> (Compositor, Client, Client, ZwlrVirtualPointerV1, u32) {
    let compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    let (window, pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");
    // A 10x10 popup at (20, 20).
    let positioner = popup_positioner(&mut client);
    positioner.set_anchor_rect(20, 20, 1, 1);
    positioner.set_anchor(xdg_positioner::Anchor::TopLeft);
    positioner.set_gravity(xdg_positioner::Gravity::BottomRight);
    let surface = client.surface();
    let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
    let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &client.qh, ());
    surface.commit();
    client.ack_configure(&xdg_surface).expect("the popup's configure");
    let buffer = client.buffer(&pool, 0, 10, 10, 40);
    client.show(&surface, &buffer, 10, 10).expect("the popup is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let pointer = agent_client.virtual_pointer();
    pointer.motion_absolute(0, 25, 25, w as u32, h as u32);
    pointer.frame();
    agent_client.sync().expect("the agent's motion");
    let popup_id = surface.id().protocol_id();
    client.wait(TIMEOUT, |app| app.pointer_at == Some((popup_id, 5.0, 5.0))).expect("the pointer is on the popup");

    popup.destroy();
    xdg_surface.destroy();
    surface.destroy();
    client.sync().expect("the popup is gone");
    let window_id = window.surface.id().protocol_id();
    (compositor, client, agent_client, pointer, window_id)
}

/// A popup under the pointer goes, and the agent presses a button with no motion before it: the press reaches the
/// window under the pointer now, never the popup gone.
#[test]
fn a_press_with_no_motion_after_a_popup_goes_reaches_the_window_under_it() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let (mut compositor, mut client, mut agent_client, pointer, window) = agent_on_a_popup_gone();
    pointer.button(1, BTN_LEFT, ButtonState::Pressed);
    pointer.button(2, BTN_LEFT, ButtonState::Released);
    pointer.frame();
    agent_client.sync().expect("the agent's press");
    let expected = (window, 25.0, 25.0);
    client.wait(TIMEOUT, |app| app.pointer_at == Some(expected)).expect("the press is on the window under the pointer");
    serves_next(&mut compositor);
}

/// A popup under the pointer goes, and the agent scrolls with no motion before it: the wheel reaches the window under
/// the pointer now, never the popup gone.
#[test]
fn a_wheel_with_no_motion_after_a_popup_goes_reaches_the_window_under_it() {
    use wayland_client::protocol::wl_pointer::Axis;
    let (mut compositor, mut client, mut agent_client, pointer, window) = agent_on_a_popup_gone();
    pointer.axis(1, Axis::VerticalScroll, 10.0);
    pointer.frame();
    agent_client.sync().expect("the agent's wheel");
    client.wait(TIMEOUT, |app| app.axis_on == Some(window)).expect("the wheel is on the window under the pointer");
    serves_next(&mut compositor);
}

/// The surface under the pointer moves, and the agent presses a button with no motion before it: the press is at the
/// point under the pointer now, in that surface's new place.
#[test]
fn a_press_with_no_motion_after_the_surface_under_it_moved_is_where_the_pointer_is() {
    use wayland_client::protocol::wl_pointer::ButtonState;
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    let (window, pool, whole) = client.window_with_buffer(w, h);
    // A 100x100 subsurface at (100, 100).
    let surface = client.surface();
    let subsurface = client.subcompositor.get_subsurface(&surface, &window.surface, &client.qh, ());
    subsurface.set_position(100, 100);
    let buffer = client.buffer(&pool, 0, 100, 100, 400);
    surface.attach(Some(&buffer), 0, 0);
    surface.damage_buffer(0, 0, 100, 100);
    surface.commit();
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let pointer = agent_client.virtual_pointer();
    pointer.motion_absolute(0, 150, 150, w as u32, h as u32);
    pointer.frame();
    agent_client.sync().expect("the agent's motion");
    let child = surface.id().protocol_id();
    client.wait(TIMEOUT, |app| app.pointer_at == Some((child, 50.0, 50.0))).expect("the pointer is on the subsurface");

    subsurface.set_position(120, 100);
    window.surface.commit();
    client.sync().expect("the subsurface moved");
    pointer.button(1, BTN_LEFT, ButtonState::Pressed);
    pointer.button(2, BTN_LEFT, ButtonState::Released);
    pointer.frame();
    agent_client.sync().expect("the agent's press");
    client.wait(TIMEOUT, |app| app.pointer_at == Some((child, 30.0, 50.0))).expect("the press is where the pointer is");
    serves_next(&mut compositor);
}

/// A popup that grabs (a menu) takes the keyboard from its window, which has it back as soon as the popup is gone; a
/// lease change dismisses a grabbing popup and gives the keyboard back too.
#[test]
fn a_grabbing_popup_holds_the_keyboard_until_it_goes() {
    use display_protocol::frame::Link;
    let mut compositor = Compositor::start_with(Options { stream: true, ..Options::default() });
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, _buffer) = show_with_keymap(&mut client);
    let window_id = window.surface.id().protocol_id();
    client.wait(TIMEOUT, |app| app.keyboard_on == Some(window_id)).expect("the window has the keyboard");
    let seat = client.seat();
    let grabbing_popup = |client: &mut Client| {
        let positioner = popup_positioner(client);
        let surface = client.surface();
        let xdg_surface = client.wm_base.get_xdg_surface(&surface, &client.qh, ());
        let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &client.qh, ());
        popup.grab(&seat, 0);
        surface.commit();
        let id = surface.id().protocol_id();
        client.wait(TIMEOUT, |app| app.keyboard_on == Some(id)).expect("the popup takes the keyboard");
        (surface, xdg_surface, popup)
    };

    let (surface, xdg_surface, popup) = grabbing_popup(&mut client);
    popup.destroy();
    xdg_surface.destroy();
    surface.destroy();
    client.wait(TIMEOUT, |app| app.keyboard_on == Some(window_id)).expect("the window has the keyboard back");

    let _menu = grabbing_popup(&mut client);
    let viewer = connect_socket(compositor.stream_socket.as_deref().expect("a stream socket"));
    let stream = viewer.try_clone().expect("a second handle on the viewer's socket");
    std::thread::spawn(move || std::io::copy(&mut &stream, &mut std::io::sink()));
    let mut link = Link::Attach { viewer: 1 }.encode();
    link.extend(Link::Grant { lease_epoch: 1, holder: true }.encode());
    (&viewer).write_all(&link).expect("the lease");
    client
        .wait(TIMEOUT, |app| app.popups_done == 1 && app.keyboard_on == Some(window_id))
        .expect("the lease change dismisses the popup and gives the window the keyboard back");
    serves_next(&mut compositor);
}

/// A window shown above another one's grabbing popup dismisses it and takes the keyboard: the keys reach the window
/// shown, not a menu hidden under it. A grabbing popup the window below opens then is dismissed at once.
#[test]
fn a_window_shown_over_a_grabbing_popup_dismisses_it_and_takes_the_keyboard() {
    let mut compositor = Compositor::start_with_agent();
    let mut below = Client::connect(&compositor.browser_socket);
    let (window, _pool, _buffer) = show_with_keymap(&mut below);
    let seat = below.seat();
    let positioner = popup_positioner(&mut below);
    let surface = below.surface();
    let xdg_surface = below.wm_base.get_xdg_surface(&surface, &below.qh, ());
    let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &below.qh, ());
    popup.grab(&seat, 0);
    surface.commit();
    let popup_id = surface.id().protocol_id();
    below.wait(TIMEOUT, |app| app.keyboard_on == Some(popup_id)).expect("the popup takes the keyboard");

    let mut above = Client::connect(&compositor.browser_socket);
    let (above_window, _above_pool, _above_buffer) = show_with_keymap(&mut above);
    let above_id = above_window.surface.id().protocol_id();
    above.wait(TIMEOUT, |app| app.keyboard_on == Some(above_id)).expect("the window shown takes the keyboard");
    below.wait(TIMEOUT, |app| app.popups_done == 1).expect("the popup under it is dismissed");
    let (keymap, size) = above.app.keymap.take().expect("the seat's keymap");
    agent_types_a(&compositor, &keymap, size);
    above.wait(TIMEOUT, |app| app.keys == [(30, true), (30, false)]).expect("the keys reach the window shown");
    below.sync().expect("the window below");
    assert!(below.app.keys.is_empty(), "the window below got keys: {:?}", below.app.keys);

    popup.destroy();
    xdg_surface.destroy();
    surface.destroy();
    let surface = below.surface();
    let xdg_surface = below.wm_base.get_xdg_surface(&surface, &below.qh, ());
    let popup = xdg_surface.get_popup(Some(&window.xdg_surface), &positioner, &below.qh, ());
    popup.grab(&seat, 0);
    surface.commit();
    below.wait(TIMEOUT, |app| app.popups_done == 2).expect("the hidden window's grabbing popup is dismissed");
    above.sync().expect("the window shown");
    assert_eq!(above.app.keyboard_on, Some(above_id), "the window shown keeps the keyboard");
    serves_next(&mut compositor);
}

/// A subsurface takes the pointer, as it shows, only while every surface above it in its tree is mapped: once its parent
/// subsurface unmaps, the pointer over it reaches the window below.
#[test]
fn a_subsurface_of_an_unmapped_subsurface_is_hidden() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    let (window, pool, whole) = client.window_with_buffer(w, h);
    // A 100x100 subsurface at (50, 50), and a 50x50 one at its own (0, 0).
    let parent = client.surface();
    let parent_role = client.subcompositor.get_subsurface(&parent, &window.surface, &client.qh, ());
    parent_role.set_position(50, 50);
    let child = client.surface();
    let _child_role = client.subcompositor.get_subsurface(&child, &parent, &client.qh, ());
    let small = client.buffer(&pool, 0, 50, 50, 200);
    child.attach(Some(&small), 0, 0);
    child.damage_buffer(0, 0, 50, 50);
    child.commit();
    let large = client.buffer(&pool, 0, 100, 100, 400);
    parent.attach(Some(&large), 0, 0);
    parent.damage_buffer(0, 0, 100, 100);
    parent.commit();
    client.show(&window.surface, &whole, w, h).expect("the window is shown");

    let mut agent_client = Client::connect(agent(&compositor));
    let pointer = agent_client.virtual_pointer();
    let mut move_to = |client: &mut Client, (x, y): (u32, u32), expected: (u32, f64, f64)| {
        pointer.motion_absolute(0, x, y, w as u32, h as u32);
        pointer.frame();
        agent_client.sync().expect("the agent's motion");
        client.wait(TIMEOUT, |app| app.pointer_at == Some(expected)).unwrap_or_else(|why| {
            panic!("at ({x}, {y}) the pointer is on {:?}, not {expected:?}: {why}", client.app.pointer_at)
        });
    };
    move_to(&mut client, (60, 60), (child.id().protocol_id(), 10.0, 10.0));
    parent.attach(None, 0, 0);
    parent.commit();
    client.show(&window.surface, &whole, w, h).expect("the parent subsurface is unmapped");
    move_to(&mut client, (61, 61), (window.surface.id().protocol_id(), 61.0, 61.0));
    serves_next(&mut compositor);
}

/// Every client of the browser socket shares one pixel bound, so a browser that opens more connections gets no more
/// of the compositor's memory. The first client shows a 1280x800 window with six subsurfaces as large, one output short
/// of the bound; every other client then crosses it with its own and is disconnected, the first keeps its copies, and
/// the compositor holds about the bound's worth of pixels where every client within a bound of its own would make it
/// hold seven times that.
#[test]
fn the_browser_socket_s_clients_share_one_pixel_bound() {
    let (w, h) = (1280, 800);
    let mut compositor = Compositor::start_with(Options { output: (w, h), ..Options::default() });
    let base = compositor.rss_kib();
    let mut clients = Vec::new();
    // A slot stays free for the client `serves_next` makes.
    for i in 0..MAX_BROWSER_CLIENTS - 1 {
        let mut c = Client::connect(&compositor.browser_socket);
        let (window, pool, buffer) = c.window_with_buffer(w, h);
        let mut children = Vec::new();
        for _ in 0..MAX_PIXEL_OUTPUTS - 2 {
            let surface = c.surface();
            let subsurface = c.subcompositor.get_subsurface(&surface, &window.surface, &c.qh, ());
            surface.attach(Some(&buffer), 0, 0);
            surface.damage_buffer(0, 0, w, h);
            surface.commit();
            children.push((surface, subsurface));
        }
        let frame = c.present(&window.surface, &buffer, (0, 0, w, h));
        if i == 0 {
            c.wait(TIMEOUT, |app| app.done.contains(&frame))
                .expect("the first client's surfaces fit the socket's bound");
        } else {
            let why = c.expect_disconnect(TIMEOUT);
            eprintln!("client {i} disconnected: {why}");
        }
        clients.push((c, window, pool, buffer, children));
    }
    let grown = compositor.rss_kib().saturating_sub(base);
    let outputs = grown * 1024 / (w * h * 4) as u64;
    eprintln!("{} clients; RSS +{grown} KiB, {outputs} outputs", clients.len());
    clients[0].0.sync().expect("the first client keeps its copies");
    assert!(outputs < 2 * MAX_PIXEL_OUTPUTS as u64, "the compositor holds {outputs} outputs of pixels");
    serves_next(&mut compositor);
}

/// Every client of the browser socket shares one protocol-object bound: a client creating objects beside one that
/// holds three quarters of the bound is disconnected once they cross it together, and the holder keeps its objects.
#[test]
fn the_browser_socket_s_clients_share_one_object_bound() {
    let mut compositor = Compositor::start();
    let mut holder = Client::connect(&compositor.browser_socket);
    let _regions: Vec<_> = (0..MAX_OBJECTS * 3 / 4).map(|_| holder.compositor.create_region(&holder.qh, ())).collect();
    holder.sync().expect("three quarters of the bound are accepted");
    hostile(&mut compositor, browser, |c| {
        for _ in 0..MAX_OBJECTS / 2 {
            c.compositor.create_region(&c.qh, ());
        }
    });
    holder.sync().expect("the holder keeps its objects");
    serves_next(&mut compositor);
}

/// A browser that maps and unmaps its window over and over: the agent's toplevel list hears of it at most once a
/// composition, so an agent that reads only once the browser is done keeps its connection, below its object and output
/// bounds, where a handle for every map would have taken it past both.
#[test]
fn a_window_mapped_and_unmapped_in_a_loop_leaves_the_agent_connected() {
    use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;
    let mut compositor = Compositor::start_with_agent();
    let mut watcher = Client::connect(agent(&compositor));
    let _list = watcher.globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&watcher.qh, 1..=3, ()).expect("the list");
    watcher.sync().expect("the agent binds the toplevel list");
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, buffer) = client.window_with_buffer(64, 64);
    let cycles = MAX_OBJECTS + 512;
    for _ in 0..cycles {
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.commit();
        window.surface.attach(None, 0, 0);
        window.surface.commit();
        // Unmapped, the window starts over from its first configure.
        client.ack_configure(&window.xdg_surface).expect("the configure after the unmap");
    }
    watcher.sync().expect("the agent stays connected");
    serves_next(&mut compositor);
}

/// An agent client that reads its toplevel list's events but never destroys a closed handle, nor sends anything, while
/// the browser maps and unmaps its window across compositions: the handles made for it count against the agent
/// socket's objects as they are made, so it is disconnected once the socket crosses its bound, and the agent's other
/// client keeps its own.
#[test]
fn an_agent_client_that_keeps_every_handle_made_for_it_disconnects() {
    use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1;
    let mut compositor = Compositor::start_with_agent();
    // Another agent client holds all but a few of the socket's objects.
    let mut filler = Client::connect(agent(&compositor));
    let _regions: Vec<_> = (0..MAX_OBJECTS - 64).map(|_| filler.compositor.create_region(&filler.qh, ())).collect();
    filler.sync().expect("the filler's objects are accepted");
    let mut observer = Client::connect(agent(&compositor));
    let _list = observer.globals.bind::<ZwlrForeignToplevelManagerV1, _, _>(&observer.qh, 1..=3, ()).expect("the list");
    observer.sync().expect("the observer binds the toplevel list");

    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, buffer) = client.window_with_buffer(64, 64);
    let mut disconnected = None;
    for _ in 0..256 {
        // Mapped through a composition, so the lists announce it, then unmapped through another, so they close it.
        client.show(&window.surface, &buffer, 64, 64).expect("the window is shown");
        let token = client.token();
        window.surface.attach(None, 0, 0);
        window.surface.frame(&client.qh, token);
        window.surface.commit();
        client
            .wait(TIMEOUT, |app| app.done.contains(&token) && app.configure.is_some())
            .expect("a composition and the configure after the unmap");
        let serial = client.app.configure.take().expect("a configure");
        window.xdg_surface.ack_configure(serial);
        if let Err(why) = observer.read_events(Duration::ZERO) {
            disconnected = Some(why);
            break;
        }
    }
    eprintln!("the observer: {disconnected:?}");
    assert!(disconnected.is_some(), "an agent client kept every handle made for it and stayed connected");
    filler.sync().expect("the filler keeps its objects");
    serves_next(&mut compositor);
}

/// The window on top unmaps: the keyboard follows to the one below at once, not at the next composition (a second
/// away here), so a key the agent presses meanwhile reaches the window it would be told is shown.
#[test]
fn the_keyboard_leaves_an_unmapped_window_at_once() {
    let options = Options { agent_uid: Some(current_uid()), compose_gap_ms: 1000, ..Options::default() };
    let mut compositor = Compositor::start_with(options);
    let mut below = Client::connect(&compositor.browser_socket);
    let _below_window = show_with_keymap(&mut below);
    let mut above = Client::connect(&compositor.browser_socket);
    let (above_window, _pool, _buffer) = show_with_keymap(&mut above);
    // Unmapped right after a composition: the next is a second away.
    above_window.surface.attach(None, 0, 0);
    above_window.surface.commit();
    above.sync().expect("the unmap");
    let (keymap, size) = below.app.keymap.take().expect("the seat's keymap");
    agent_types_a(&compositor, &keymap, size);
    below
        .wait(Duration::from_millis(500), |app| app.keys == [(30, true), (30, false)])
        .expect("the keys reach the window shown before the next composition");
    above.sync().expect("the unmapped window");
    assert!(above.app.keys.is_empty(), "the unmapped window got keys: {:?}", above.app.keys);
    serves_next(&mut compositor);
}

/// The last window shown unmaps: the keyboard leaves it, so no key reaches it hidden.
#[test]
fn the_keyboard_leaves_the_last_window_unmapped() {
    let mut compositor = Compositor::start();
    let mut client = Client::connect(&compositor.browser_socket);
    let (window, _pool, _buffer) = show_with_keymap(&mut client);
    client.wait(TIMEOUT, |app| app.keyboard_on.is_some()).expect("the window has the keyboard");
    window.surface.attach(None, 0, 0);
    window.surface.commit();
    client.wait(TIMEOUT, |app| app.keyboard_on.is_none()).expect("the keyboard leaves the hidden window");
    serves_next(&mut compositor);
}

/// A window unmapped and mapped again before the next composition takes the keyboard back at once.
#[test]
fn the_keyboard_returns_to_a_window_mapped_again_at_once() {
    let options = Options { agent_uid: Some(current_uid()), compose_gap_ms: 1000, ..Options::default() };
    let mut compositor = Compositor::start_with(options);
    let mut below = Client::connect(&compositor.browser_socket);
    let _below_window = show_with_keymap(&mut below);
    let mut above = Client::connect(&compositor.browser_socket);
    let (above_window, _pool, buffer) = show_with_keymap(&mut above);
    // Unmapped and mapped again right after a composition: the next is a second away.
    above_window.surface.attach(None, 0, 0);
    above_window.surface.commit();
    above_window.surface.commit();
    above.ack_configure(&above_window.xdg_surface).expect("configured again");
    above.present(&above_window.surface, &buffer, (0, 0, 64, 64));
    above.sync().expect("the remap");
    let (keymap, size) = below.app.keymap.take().expect("the seat's keymap");
    agent_types_a(&compositor, &keymap, size);
    above
        .wait(Duration::from_millis(500), |app| app.keys == [(30, true), (30, false)])
        .expect("the keys reach the window mapped again before the next composition");
    below.sync().expect("the window below");
    assert!(below.app.keys.is_empty(), "the window below got keys: {:?}", below.app.keys);
    serves_next(&mut compositor);
}

/// With several windows, a line for the keyboard goes only to the one shown, named by the number `v` gives for it once
/// its client knows it is the active one. A window that comes up in the middle of a text or of a shortcut gets none of
/// it.
#[test]
fn with_several_windows_the_keyboard_reaches_the_one_named_while_it_shows() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _keyboard = client.keyboard();
    let (first, _first_pool, under) = client.window_with_buffer(w, h);
    let mut injection = injection(&compositor);
    assert_eq!(inject(&mut injection, "v"), "err no-window");
    client.show(&first.surface, &under, w, h).expect("a window");
    assert_eq!(inject(&mut injection, "v"), "shown 1 1");
    assert_eq!(inject(&mut injection, "k root:7 enter"), "ok", "alone, its PID names it");

    let (second, _second_pool, over) = client.window_with_buffer(w, h);
    client.show(&second.surface, &over, w, h).expect("a second window");
    assert_eq!(inject(&mut injection, "v"), "changing 2 2");
    client.ack_configure(&second.xdg_surface).expect("the second window is told it is active");
    client.sync().expect("acknowledged");
    assert_eq!(inject(&mut injection, "v"), "shown 2 2");

    (client.app.keys, client.app.keys_on) = Default::default();
    for (target, refusal) in [("root:7", "err ambiguous-root-pid"), ("root:7:1", "err window-not-shown")] {
        for (command, what) in [("t", " 61"), ("t", ""), ("k", " delete"), ("h", " ctrl a")] {
            assert_eq!(inject(&mut injection, &format!("{command} {target}{what}")), refusal, "{command}{what}");
        }
        assert_eq!(inject(&mut injection, "u root:7 c3a9"), "err target-changed");
    }
    client.sync().expect("what came");
    assert_eq!(client.app.keys, [], "a line refused types nothing");

    for line in ["t root:7:2 61", "k root:7:2 delete", "h root:7:2 ctrl a", "t root:7:2", "u root:7 c3a9"] {
        assert_eq!(inject(&mut injection, line), "ok", "{line}");
    }
    client.sync().expect("the keys");
    let front = Some(second.surface.id().protocol_id());
    assert!(client.app.keys.len() >= 10, "{:?}", client.app.keys);
    assert!(client.app.keys_on.iter().all(|&on| on == front), "{:?} is not {front:?}", client.app.keys_on);

    // Capitals, whose Shift goes first, and a shortcut, cut at each of their first keys' events.
    let text = format!("t root:7:2 {}", "41".repeat(40));
    let cuts = (1..=6).map(|n| (n, text.as_str())).chain((1..=4).map(|n| (n, "h root:7:2 ctrl,shift,alt,meta a")));
    // By a window that stays, and by one gone again before the line's next key.
    for ((n, line), brief) in cuts.flat_map(|cut| [(cut, false), (cut, true)]) {
        // The second window's own configures, which it need not acknowledge, are not the third's first one.
        client.app.configure = None;
        let (third, _third_pool, above) = client.window_with_buffer(w, h);
        let third_id = third.surface.id().protocol_id();
        (client.app.keys, client.app.keys_on) = Default::default();
        injection.write_all(format!("{line}\n").as_bytes()).expect("write to the injection socket");
        client.wait(TIMEOUT, |app| app.keys.len() >= n).expect("the line begins");
        client.show(&third.surface, &above, w, h).expect("a window over it");
        let close = |client: &mut Client| {
            third.toplevel.destroy();
            third.xdg_surface.destroy();
            third.surface.destroy();
            client.sync().expect("the second window shows again");
        };
        if brief {
            close(&mut client);
        }
        assert_eq!(answer(&mut injection), "err target-changed", "{line} cut at {n}");
        client.sync().expect("what came");
        let (keys, on) = (&client.app.keys, &client.app.keys_on);
        assert!(!on.contains(&Some(third_id)), "{line} cut at {n}: {keys:?} on {on:?}, not {third_id}");
        assert_eq!(client.app.entered_held, [], "{line} cut at {n}: a key held went to the window that opened");
        let down = |pressed| keys.iter().filter(|key| key.1 == pressed).count();
        assert_eq!(down(true), down(false), "{line} cut at {n} left a key held: {keys:?}");
        if !brief {
            close(&mut client);
        }
    }
    serves_next(&mut compositor);
}

/// Desktop (`e`) and targeted (`s`) wheel lines move the pointer and scroll only when a surface of the target takes
/// input there and the pointer is free.
#[test]
fn desktop_and_targeted_scroll_lines_reach_the_window_or_refuse_off_it() {
    let mut compositor = Compositor::start_with_agent();
    let (w, h) = OUTPUT;
    let mut client = Client::connect(&compositor.browser_socket);
    let _pointer = client.pointer();
    let (window, _pool, whole) = client.window_with_buffer(w, h);
    client.show(&window.surface, &whole, w, h).expect("the window is shown");
    let window_id = window.surface.id().protocol_id();

    let mut injection = injection(&compositor);
    assert_eq!(inject(&mut injection, "e 5000 5000 0 15.0"), "err no-surface-at-point");
    assert_eq!(inject(&mut injection, "e 120 140 2 15.0"), "err bad-args");
    assert_eq!(inject(&mut injection, "e 120 140 0 15.0"), "ok");
    client
        .wait(TIMEOUT, |app| app.pointer_at == Some((window_id, 120.0, 140.0)) && app.axis_on == Some(window_id))
        .expect("the desktop wheel reaches the window at the point");

    client.app.axis_on = None;
    assert_eq!(inject(&mut injection, "s root:7 w 5000 5000 2 0 15.0"), "err no-surface-at-point");
    assert_eq!(inject(&mut injection, "s root:7 w 180 160 0 0 15.0"), "err bad-args");
    assert_eq!(inject(&mut injection, "s root:7 w 180 160 2 0 15.0"), "ok");
    client
        .wait(TIMEOUT, |app| app.pointer_at == Some((window_id, 180.0, 160.0)) && app.axis_on == Some(window_id))
        .expect("the targeted wheel reaches the window at its pixel");

    // While a button is held, a targeted wheel is refused so it cannot go to a surface held by the press.
    assert_eq!(inject(&mut injection, "b root:7 0 272 1"), "ok");
    assert_eq!(inject(&mut injection, "s root:7 w 180 160 1 0 15.0"), "err pointer-busy");
    // Its own press may have opened a window: the button is let go all the same, though the PID now names neither.
    let (second, _second_pool, over) = client.window_with_buffer(w, h);
    client.show(&second.surface, &over, w, h).expect("a second window");
    assert_eq!(inject(&mut injection, "b root:7 0 272 0"), "ok");
    assert_eq!(inject(&mut injection, "b root:7 0 272 1"), "err ambiguous-root-pid");
    client.sync().expect("the buttons");
    assert_eq!(client.app.buttons.iter().map(|button| button.1).collect::<Vec<_>>(), [true, false]);
    serves_next(&mut compositor);
}
