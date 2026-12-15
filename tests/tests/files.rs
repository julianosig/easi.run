//! Files between the person and the browser (docs/design.md §3.6): a download reaches the person holding control,
//! byte-exact, through the single-use ticket of its native download, and nobody else; one far larger than the browser's
//! memory streams at the person's pace; a cancelled one, one whose lease moves, or one whose connection drops and that
//! Chromium starts again ends as a failure, never mixed; a file the person gives the page's file chooser, or drops on
//! the page, reaches the page byte-exact.

mod common;

// The fixture host's download bytes, read from its source.
#[path = "../../bench/src/pattern.rs"]
mod pattern;

use std::time::{Duration, Instant};

use common::{ARTICLE, Admin, INSTANCE, SAVE, UPLOAD, Viewer, page_text};
use display_protocol::{FILE_TICKET, LeaseHolder, Message, UPLOAD_CHUNK, UPLOAD_WINDOW};
use pattern::big_byte;

const DOWNLOAD: &str = "https://fixture.bench/download.html";
const DROP_ZONE: &str = "https://fixture.bench/drop.html";

/// The fixture's file: byte i is (i * 7 + i >> 8) & 255.
fn expected() -> Vec<u8> {
    (0..300_000usize).map(|i| ((i * 7 + (i >> 8)) & 255) as u8).collect()
}

/// The offer of the first download this viewer got (its size must be known), and its ticket.
async fn offered(viewer: &Viewer) -> (u32, u32, String, [u8; FILE_TICKET]) {
    let (epoch, file, name, size) = viewer.wait_for("a download offer", |s| s.offers.first().cloned()).await;
    assert!(size.is_some(), "{name} was offered without its size");
    let ticket = viewer.wait_for("its ticket", |s| s.links.iter().find(|l| l.1 == file).map(|l| l.2)).await;
    (epoch, file, name, ticket)
}

/// Clicks at (`x`, `y`) until a download is offered, giving each click three seconds: a click that lands before the
/// page's script runs (or the PDF viewer has loaded) does nothing, and a save Chrome refuses for want of the click's
/// user activation (on a loaded host it can reach Chrome's browser process after the page's request) is tried again
/// at the next.
async fn click_until_offered(person: &Viewer, held: u32, x: u16, y: u16) {
    person.click_until(held, (x, y), 6, |seen| !seen.offers.is_empty()).await;
}

/// The size the first download was offered with.
fn offered_size(viewer: &Viewer) -> Option<u64> {
    viewer.seen.lock().unwrap().offers.first().and_then(|o| o.3)
}

/// Fetches a whole download; the status and the bytes.
async fn fetch(admin: &Admin, session: &str, ticket: &[u8]) -> (u16, Vec<u8>) {
    let response = admin.download(session, ticket).await;
    let status = response.status().as_u16();
    (status, response.bytes().await.map(|b| b.to_vec()).unwrap_or_default())
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_download_reaches_the_holder_byte_exact_and_nobody_else() {
    let admin = Admin::login().await;
    let other = Admin::login().await;
    let (session, person, held) = admin.hold(DOWNLOAD, "Download").await;
    let watcher = admin.watch(&session, 0).await;
    click_until_offered(&person, held, 640, 400).await;
    let (epoch, file, name, ticket) = offered(&person).await;
    assert_eq!((epoch, name.as_str()), (held, "relatório.dat"));
    // Another login cannot use the ticket (and does not spend it).
    assert_eq!(fetch(&other, &session, &ticket).await.0, 404);
    let response = admin.download(&session, &ticket).await;
    assert_eq!(response.status().as_u16(), 200);
    let disposition = response.headers()["content-disposition"].to_str().unwrap().to_owned();
    assert!(disposition.contains("filename*=UTF-8''relat%C3%B3rio.dat"), "{disposition}");
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(offered_size(&person), Some(300_000));
    assert_eq!(response.headers()["content-length"], "300000");
    let received = response.bytes().await.expect("the whole download").to_vec();
    assert!(received == expected(), "the download arrived byte-exact ({} bytes)", received.len());
    assert_eq!(person.wait_for("the end", |s| s.ends.first().copied()).await, (file, Some(300_000)));
    // Single use.
    assert_eq!(fetch(&admin, &session, &ticket).await.0, 404);
    let seen = |v: &Viewer| {
        let s = v.seen.lock().unwrap();
        (s.offers.len() + s.links.len() + s.ends.len(), s.pieces)
    };
    assert_eq!(seen(&watcher), (0, 0), "a watcher got the download");
    assert_eq!(seen(&person).1, 0, "download bytes reached the WebSocket");
    watcher.close().await;
    person.close().await;
    admin.stop(&session).await;
}

/// Whether the screen shows ink (text, on a page that is white) at `(x, y)`.
fn ink(screen: &common::Screen, x: u16, y: u16) -> bool {
    screen.pixel((x, y)).is_some_and(|[r, g, b]| r < 140 && g < 140 && b < 140)
}

/// The cgroup of the session's browser container.
fn browser(session: &str) -> std::path::PathBuf {
    common::cgroup(&format!("{INSTANCE}-{session}-browser"))
}

/// The tmpfs and shared memory the browser container of that cgroup holds now.
fn shmem(browser: &std::path::Path) -> u64 {
    let stat = std::fs::read_to_string(browser.join("memory.stat")).expect("the browser's memory.stat");
    stat.lines().find_map(|l| l.strip_prefix("shmem ")).and_then(|v| v.parse().ok()).expect("shmem")
}

/// A session on the big-download page, its holder, and the download's response once the holder clicked.
async fn big(admin: &Admin, size: u64) -> (String, Viewer, u32, u32, reqwest::Response) {
    big_at(admin, &format!("https://fixture.bench/big.html?size={size}")).await
}

/// [`big`], for the big-download page at `url`.
async fn big_at(admin: &Admin, url: &str) -> (String, Viewer, u32, u32, reqwest::Response) {
    let (session, person, held) = admin.hold(url, "Big download").await;
    click_until_offered(&person, held, 640, 400).await;
    let (_, file, name, ticket) = offered(&person).await;
    assert_eq!(name, "big.bin");
    let response = admin.download(&session, &ticket).await;
    assert_eq!(response.status().as_u16(), 200);
    (session, person, held, file, response)
}

/// Reads `response`, checking every byte against the fixture, at most `rate` bytes a second; the bytes read, and
/// whether it ended cleanly (false: it failed).
async fn read(response: &mut reqwest::Response, from: u64, rate: u64, upto: u64) -> (u64, bool) {
    let (started, mut at) = (Instant::now(), from);
    while at < upto {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                for (i, &b) in chunk.iter().enumerate() {
                    assert_eq!(b, big_byte(at + i as u64), "byte {} of the download", at + i as u64);
                }
                at += chunk.len() as u64;
            }
            Ok(None) => return (at, true),
            Err(_) => return (at, false),
        }
        while (at - from) as f64 > started.elapsed().as_secs_f64() * rate as f64 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    (at, true)
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_download_far_larger_than_the_browsers_memory_streams_at_the_persons_pace() {
    const SIZE: u64 = (4 << 30) + (1 << 20); // Past 32-bit sizes, and 16 times the browser's downloads tmpfs.
    let admin = Admin::login().await;
    let (session, person, _, file, mut response) = big(&admin, SIZE).await;
    // The person's browser knows the total from the start: percentage and time left.
    assert_eq!(offered_size(&person), Some(SIZE));
    assert_eq!(response.headers()["content-length"], SIZE.to_string().as_str());
    let browser = browser(&session);
    let baseline = shmem(&browser);
    let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(baseline));
    let sampler = {
        let peak = peak.clone();
        tokio::spawn(async move {
            loop {
                peak.fetch_max(shmem(&browser), std::sync::atomic::Ordering::Relaxed);
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
    };
    // Far slower than the fixture serves for ten seconds: the browser must wait for the person, not fill its tmpfs.
    let (slow, ok) = read(&mut response, 0, 4 << 20, 40 << 20).await;
    assert!(ok, "the download failed after {slow} bytes while the person read slowly");
    let (at, ok) = read(&mut response, slow, u64::MAX, u64::MAX).await;
    sampler.abort();
    assert!(ok && at == SIZE, "the download ended cleanly at {at} of {SIZE} bytes");
    assert_eq!(person.wait_for("the end", |s| s.ends.first().copied()).await, (file, Some(SIZE)));
    let grew = peak.load(std::sync::atomic::Ordering::Relaxed).saturating_sub(baseline);
    assert!(grew < 160 << 20, "the browser's tmpfs grew by {} MiB", grew >> 20);
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_download_the_person_cancels_fails_and_is_discarded() {
    let admin = Admin::login().await;
    let (session, person, _, file, mut response) = big(&admin, 1 << 30).await;
    let browser = browser(&session);
    let baseline = shmem(&browser);
    let (at, ok) = read(&mut response, 0, u64::MAX, 8 << 20).await;
    assert!(ok && at >= 8 << 20);
    drop(response);
    assert_eq!(person.wait_for("the failure", |s| s.ends.first().copied()).await, (file, None));
    // The browser keeps downloading it, and the launcher throws its bytes away.
    for _ in 0..30 {
        let grew = shmem(&browser).saturating_sub(baseline);
        assert!(grew < 160 << 20, "the browser's tmpfs grew by {} MiB after the cancel", grew >> 20);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_download_whose_connection_drops_fails_and_never_reaches_the_holder_mixed() {
    // The fixture breaks the first connection after 32 MiB and serves other bytes to any later one, which Chromium asks
    // for when it starts the download again on its own: the person gets only the first bytes, then a failure.
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let url = format!("https://fixture.bench/big.html?size={}&cut={}&id={id}", 1u64 << 30, 32u64 << 20);
    let admin = Admin::login().await;
    let (session, person, _, file, mut response) = big_at(&admin, &url).await;
    let (at, ok) = read(&mut response, 0, u64::MAX, u64::MAX).await;
    assert!(!ok && at <= 32 << 20, "the download ended cleanly at {at} bytes");
    assert_eq!(person.wait_for("the failure", |s| s.ends.first().copied()).await, (file, None));
    // Chromium asks again on its own, which can come after the person heard of the failure.
    let requests = || {
        let (ok, log) = common::docker(&["logs", "easi-run-bench-fixtures-1"]);
        assert!(ok, "{log}");
        log.lines().filter(|line| line.starts_with(&format!("big {id}: request"))).count()
    };
    let asked = common::until!(100, Duration::from_millis(100), Some(requests()).filter(|&n| n >= 2));
    assert!(asked.is_some(), "Chromium asked for the download {} times: it never wrote it again", requests());
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_download_fails_when_control_moves_and_is_not_offered_to_the_next_holder() {
    let admin = Admin::login().await;
    let (session, person, _, file, mut response) = big(&admin, 1 << 30).await;
    let (at, ok) = read(&mut response, 0, u64::MAX, 8 << 20).await;
    assert!(ok && at >= 8 << 20);
    let next = admin.watch(&session, 0).await;
    next.wait_lease(LeaseHolder::Other).await;
    admin.take(&session, &next).await;
    let (_, ok) = read(&mut response, at, u64::MAX, u64::MAX).await;
    assert!(!ok, "the download ended cleanly after control moved");
    tokio::time::sleep(Duration::from_secs(2)).await;
    let reoffered = {
        let s = next.seen.lock().unwrap();
        s.offers.iter().any(|o| o.1 == file) || !s.links.is_empty()
    };
    assert!(!reoffered, "the next holder was offered the download");
    next.close().await;
    person.close().await;
    admin.stop(&session).await;
}

/// The 32-bit FNV-1a hash the upload fixture shows for a file.
fn fnv1a(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c_9dc5u32, |h, &b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

/// Uploads `bytes` as `name`, within the window the display acknowledges, and waits until the browser stored it. An
/// upload the display failed on the way, which it no longer acknowledges, fails at once.
async fn upload(person: &Viewer, epoch: u32, id: u32, name: &str, bytes: &[u8]) {
    let size = bytes.len() as u64;
    person.send(Message::UploadStart { lease_epoch: epoch, upload: id, size, name: name.into() }).await;
    let mut sent = 0u64;
    while sent < size {
        let (acked, ended) = {
            let seen = person.seen.lock().unwrap();
            let acked = seen.acks.iter().filter(|a| a.0 == id).map(|a| a.1).max().unwrap_or(0);
            (acked, seen.uploaded.iter().find(|u| u.0 == id).map(|u| u.1))
        };
        assert_ne!(ended, Some(false), "the browser stored {name}");
        if sent - acked >= UPLOAD_WINDOW {
            tokio::time::sleep(Duration::from_millis(10)).await;
            continue;
        }
        let end = (sent + UPLOAD_CHUNK as u64).min(size).min(acked + UPLOAD_WINDOW);
        let data = bytes[sent as usize..end as usize].to_vec();
        person.send(Message::UploadData { lease_epoch: epoch, upload: id, offset: sent, data }).await;
        sent = end;
    }
    let stored = person.wait_for("the upload's result", |s| s.uploaded.iter().find(|u| u.0 == id).map(|u| u.1)).await;
    assert!(stored, "the browser stored {name}");
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_file_given_to_the_pages_chooser_or_dragged_and_dropped_on_it_reaches_the_page_byte_exact() {
    let admin = Admin::login().await;
    let (session, person, held) = admin.hold(UPLOAD, "Upload").await;
    let watcher = admin.watch(&session, 0).await;
    // The person drags two files over the page and away again: the page sees them come (with their media types) and
    // go.
    let types = vec!["image/png".to_owned(), "application/pdf".to_owned()];
    // The drag stays over the page, moving, until the page lists it: a second line under "No file yet.", as the
    // screen shows it. One that comes and goes faster than a busy browser tells its page of it is seen by no page:
    // once, beside the other suites, a drag of 600 ms was not.
    let mut x = 600;
    let entered = common::until!(100, Duration::from_millis(100), {
        person.send(Message::FileDrag { lease_epoch: held, x, y: 400, types: types.clone() }).await;
        x = 1240 - x;
        let second_line = common::PAGE_TOP + 96..common::PAGE_TOP + 124;
        let screen = common::screen(&person);
        second_line.step_by(2).any(|y| (40..300).step_by(2).any(|x| ink(&screen, x, y))).then_some(())
    });
    assert!(entered.is_some(), "the page never listed the drag over it");
    person.send(Message::FileDragEnd { lease_epoch: held }).await;
    // Then drags a file over it and lets go: the page's drag holds through the session's first upload, and a click
    // after it neither drops nor reaches the page's file input; then the file drops.
    let dropped: Vec<u8> = (0..1_572_864u32).map(|i| (i * 7) as u8).collect();
    person.send(Message::FileDrag { lease_epoch: held, x: 640, y: 400, types: vec!["image/png".into()] }).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    upload(&person, held, 1, "foto.png", &dropped).await;
    person.click(held, 640, 400).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(person.seen.lock().unwrap().requests.is_empty(), "a click during the held drag reached the page");
    person.send(Message::FileDrop { lease_epoch: held, x: 640, y: 400, uploads: vec![1] }).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    // Then clicks the page's file input: the page's chooser asks the person, through the portal and the display.
    person.click(held, 640, 400).await;
    let (epoch, request) = person.wait_for("the file chooser request", |s| s.requests.first().copied()).await;
    assert_eq!(epoch, held);
    let chosen: Vec<u8> = (0..300_000u32).map(|i| (i * 13 + (i >> 9)) as u8).collect();
    upload(&person, held, 2, "relatório.bin", &chosen).await;
    person.send(Message::FileChoose { lease_epoch: held, request, uploads: vec![2] }).await;
    // Two drops back to back both arrive, one after the other, and a drag over the page asked for meanwhile resumes
    // after them.
    upload(&person, held, 3, "a.txt", b"first").await;
    upload(&person, held, 4, "b.txt", b"second").await;
    person.send(Message::FileDrop { lease_epoch: held, x: 640, y: 400, uploads: vec![3] }).await;
    person.send(Message::FileDrop { lease_epoch: held, x: 640, y: 400, uploads: vec![4] }).await;
    person.send(Message::FileDrag { lease_epoch: held, x: 640, y: 400, types: vec!["text/plain".into()] }).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    person.send(Message::FileDragEnd { lease_epoch: held }).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(watcher.seen.lock().unwrap().requests.is_empty(), "a watcher was asked for files");
    admin.hand_back(&session, &person).await;
    let text = page_text(&admin, &session).await;
    let expect = |how: &str, name: &str, bytes: &[u8]| format!("{how} {name} {} {:08x}", bytes.len(), fnv1a(bytes));
    assert!(text.contains(&expect("chosen", "relatório.bin", &chosen)), "the chooser's file: {text}");
    assert!(text.contains(&expect("dropped", "foto.png", &dropped)), "the dropped file: {text}");
    assert!(text.contains(&expect("dropped", "a.txt", b"first")), "the first of two drops: {text}");
    assert!(text.contains(&expect("dropped", "b.txt", b"second")), "the second of two drops: {text}");
    let lines = |line: &str| text.matches(&format!("static = \"{line}\"")).count();
    assert_eq!(lines("entered Files file:image/png,file:application/pdf"), 1, "the drag over the page: {text}");
    // The drag held while the file uploaded, and the drop's own drag.
    assert_eq!(lines("entered Files file:image/png"), 2, "the held drag: {text}");
    // The two drops' own drags, and the drag that waited for them.
    assert_eq!(lines("entered Files file:text/plain"), 3, "the drag resumed after the drops: {text}");
    assert_eq!(lines("drag left"), 3, "each drag over the page left it or gave way to its drop: {text}");
    assert_eq!(text.matches("static = \"dropped ").count(), 3, "the uploaded files dropped, nothing else: {text}");
    watcher.close().await;
    person.close().await;
    admin.stop(&session).await;
}

/// A file dropped on a page's drop zone (only the zone takes it, as image tools have it, while the page animates)
/// reaches the page, not a tab of its own that Chrome opens it in.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_file_dropped_on_a_busy_pages_drop_zone_reaches_the_page() {
    let admin = Admin::login().await;
    let (session, person, held) = admin.hold(DROP_ZONE, "Drop zone").await;
    let photo: Vec<u8> = (0..200_000u32).map(|i| (i * 11) as u8).collect();
    // The drag moves over the zone, as a person's does, until the page shows it takes it: the zone's border turns
    // from grey to pink as its `dragenter` runs, and its `dragover`, which is what lets a drop in, runs with it. A
    // file let go before that is the browser's to open (a busy page under a busy processor took its time: dropped
    // 300 ms after one move, 3 of 12 runs with busy loops on the browser's processors lost the file or opened it).
    let taken = common::until!(100, Duration::from_millis(100), {
        let x = 640 + (person.logged() % 2) as u16;
        person.send(Message::FileDrag { lease_epoch: held, x, y: 400, types: vec!["image/png".into()] }).await;
        // The zone's top border, two pixels into its four, along a stretch of its dashes.
        let screen = common::screen(&person);
        let pink = |x: u16| screen.pixel((x, 150 + common::PAGE_TOP + 2)).is_some_and(|[r, g, _]| r > 180 && g < 100);
        (300..500).step_by(2).any(pink).then_some(())
    });
    assert!(taken.is_some(), "the page never showed that its zone takes the drag");
    upload(&person, held, 1, "praia.png", &photo).await;
    person.send(Message::FileDrop { lease_epoch: held, x: 640, y: 400, uploads: vec![1] }).await;
    // Control given back ends the drop if the browser has not read it yet. The page writes a line under the zone
    // once it has read the file: control is given back when that line shows on the screen (ink where the page was
    // white), however long a busy page on a busy processor takes (six seconds fell short once beside the other
    // suites). With sixteen busy loops on the browser's two processors, 12 runs of 12 pass. With the browser held to
    // half a processor they do not, and cannot: this page's own script takes three quarters of one, and the agent
    // then gets no reading of it at all.
    let line = common::PAGE_TOP + 620;
    let written = common::until!(600, Duration::from_millis(100), {
        let screen = common::screen(&person);
        (line + 4..line + 60).step_by(2).any(|y| (40..360).step_by(2).any(|x| ink(&screen, x, y))).then_some(())
    });
    assert!(written.is_some(), "the page never showed the line of a file it read");
    admin.hand_back(&session, &person).await;
    // The page says so once it has read the file: asked until it does.
    let expect = format!("dropped praia.png {} {:08x}", photo.len(), fnv1a(&photo));
    let mut text = String::new();
    common::until!(30, Duration::from_millis(500), {
        text = page_text(&admin, &session).await;
        text.contains(&expect).then_some(())
    });
    assert!(text.contains(&expect), "the dropped file: {text}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn an_element_dragged_within_the_page_drops_where_the_person_lets_go() {
    let admin = Admin::login().await;
    let (session, person, first) = admin.hold("https://fixture.bench/dnd.html", "Drag and drop").await;
    // The person leaves the middle button held and control changes hands: the next holder starts with every button up.
    use display_protocol::PointerKind;
    person.send(Message::Pointer { lease_epoch: first, kind: PointerKind::Down, button: 1, x: 600, y: 650 }).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    admin.hand_back(&session, &person).await;
    let held = admin.take(&session, &person).await;
    // The person presses on the element, moves in steps past the drag threshold to the zone, and lets go there: the
    // browser starts its own drag, which the display carries with the pointer.
    let pointer = |kind, x| person.pointer(held, kind, x, 440);
    pointer(PointerKind::Move, 230).await;
    pointer(PointerKind::Down, 230).await;
    for x in (240..=1000).step_by(40) {
        tokio::time::sleep(Duration::from_millis(30)).await;
        pointer(PointerKind::Move, x).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    pointer(PointerKind::Up, 1000).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    admin.hand_back(&session, &person).await;
    let text = page_text(&admin, &session).await;
    for step in ["started", "over the zone", "dropped logo"] {
        assert!(text.contains(&format!("static = \"{step}\"")), "{step}: {text}");
    }
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_file_the_page_saves_reaches_the_holder_byte_exact() {
    let admin = Admin::login().await;
    let (session, person, held) = admin.hold(SAVE, "Save").await;
    // The page's save dialog goes through the portal's SaveFile, as the PDF viewer's download button does.
    click_until_offered(&person, held, 640, 400).await;
    let (_, _, name, ticket) = offered(&person).await;
    assert_eq!(name, "notas.txt");
    let (status, received) = fetch(&admin, &session, &ticket).await;
    assert_eq!(status, 200);
    let expected = format!("Notas salvas: {}", "ação ".repeat(1000));
    assert!(received == expected.as_bytes(), "the saved file arrived byte-exact ({} bytes)", received.len());
    person.close().await;
    admin.stop(&session).await;
}

/// Chromium's own "Save as" of a page (Ctrl+S, or the page's context menu) saves it as one file, MHTML, and that file
/// reaches the holder whole: its closing boundary last, and the page's text in it.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_page_saved_with_chromes_save_as_reaches_the_holder_as_one_file() {
    use display_protocol::keys::{LEFTCTRL, S};
    let admin = Admin::login().await;
    let (session, person, held) = admin.hold(ARTICLE, "Static article").await;
    // Pressed again until a file is offered: a press that lands before the page has focus saves nothing.
    for _ in 0..4 {
        person.chord(held, &[LEFTCTRL, S]).await;
        let pressed = Instant::now();
        while pressed.elapsed() < Duration::from_secs(5) && person.seen.lock().unwrap().offers.is_empty() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        if !person.seen.lock().unwrap().offers.is_empty() {
            break;
        }
    }
    let (_, _, name, ticket) = offered(&person).await;
    assert_eq!(name, "Static article.mhtml");
    let (status, received) = fetch(&admin, &session, &ticket).await;
    let text = String::from_utf8_lossy(&received);
    let boundary = text.split("boundary=\"").nth(1).and_then(|b| b.split('"').next()).expect("an MHTML header");
    assert!(status == 200 && text.trim_end().ends_with(&format!("--{boundary}--")), "{status}: {} bytes", text.len());
    assert!(text.contains("Static article"), "the page is in it");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn the_pdf_viewers_download_button_reaches_the_holder() {
    let admin = Admin::login().await;
    let session = admin.create("https://fixture.bench/sample.pdf").await;
    // A fresh session: the viewer opens holding control.
    let person = admin.watch(&session, 0).await;
    let held = person.wait_lease(LeaseHolder::You).await;
    // The viewer's download button, at the right of its toolbar on a 1280-pixel screen.
    click_until_offered(&person, held, 1176, 28 + common::PAGE_TOP).await;
    let (_, _, name, ticket) = offered(&person).await;
    let expected = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/../bench/fixtures/sample.pdf")).unwrap();
    let (status, received) = fetch(&admin, &session, &ticket).await;
    assert!(name.ends_with(".pdf") && status == 200 && received == expected, "the PDF arrived: {name} ({status})");
    person.close().await;
    admin.stop(&session).await;
}

/// What the agent does with files while it holds control, as the administrator's permissions allow (`agent_files`):
/// they change the admin for everyone.
mod exclusive {
    use super::*;
    use common::{first_window, until};
    use reqwest::Method;
    use serde_json::{Value, json};

    /// The uid and groups a chat's program runs as.
    const RUNNER: &str = "10007:10007";

    /// A tool of the agent's files, called as the session's agent: its structured result, or why it failed.
    async fn tool(admin: &Admin, session: &str, name: &str, arguments: Value) -> Result<Value, String> {
        let called = admin.agent(session, name, arguments).await.map_err(|e| format!("{e:?}"))?;
        if called["isError"] == json!(true) {
            return Err(called["content"][0]["text"].as_str().unwrap_or_default().to_owned());
        }
        Ok(called["structuredContent"].clone())
    }

    /// The agent reads the page's window, as it must before clicking in it, then clicks its middle.
    async fn click_middle(admin: &Admin, session: &str) {
        let (pid, window) = admin.wait_windows(session, "the page's window", first_window).await;
        let read = json!({"pid": pid, "window_id": window});
        tool(admin, session, "get_window_state", read).await.expect("the agent reads the window");
        let click = json!({"pid": pid, "window_id": window, "x": 640, "y": 400});
        tool(admin, session, "click", click).await.expect("the agent's click");
    }

    /// The agent clicks the middle of the page until list_files shows what `found` looks for.
    async fn click_until<T>(admin: &Admin, session: &str, mut found: impl FnMut(&Value) -> Option<T>) -> T {
        for _ in 0..6 {
            click_middle(admin, session).await;
            let seen = until!(6, Duration::from_millis(500), {
                found(&tool(admin, session, "list_files", json!({})).await.expect("list_files"))
            });
            if let Some(seen) = seen {
                return seen;
            }
        }
        panic!("the agent's clicks never showed what was looked for");
    }

    /// What a command in a chat's container writes, and whether it succeeded.
    fn in_chat(container: &str, user: &str, command: &str, input: &[u8]) -> (bool, Vec<u8>) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new("docker")
            .args(["exec", "-i", "-u", user, container, "sh", "-c", command])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("docker runs");
        child.stdin.take().unwrap().write_all(input).unwrap();
        let output = child.wait_with_output().unwrap();
        (output.status.success(), output.stdout)
    }

    /// A chat's own tool call, and its result.
    fn chat_tool(container: &str, name: &str, arguments: Value) -> Value {
        let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}}});
        let answers = common::mcp(container, RUNNER, &[hello, common::call(2, name, json!({"arguments": arguments}))]);
        let answer = common::answer(&answers, 2);
        assert_ne!(answer["isError"], true, "{answer}");
        answer["structuredContent"].clone()
    }

    /// What a person typed is taken out of a file's name, which a page chose, and never out of what easi.run itself
    /// wrote: a word they typed, however common, leaves the agent's URLs and fields working.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_word_a_person_typed_breaks_no_file_url_and_stays_out_of_a_file_s_name() {
        let admin = Admin::login().await;
        let policy = json!({"downloads": "allow", "transfers": "allow"});
        admin.call(Method::PUT, "/api/agent-files", Some(policy)).await.expect("the permissions");
        let session = admin.create(DOWNLOAD).await;
        admin.wait_title(&session, "Download").await;
        let person = admin.watch(&session, 0).await;
        person.wait_lease(LeaseHolder::Agent).await;
        let held = admin.take(&session, &person).await;
        for word in ["file", "sessions", "downloads"] {
            person.send(Message::Clipboard { lease_epoch: held, text: word.into() }).await;
        }
        person.send(Message::Clipboard { lease_epoch: held, text: "relatório".into() }).await;
        tokio::time::sleep(Duration::from_millis(800)).await;
        admin.hand_back(&session, &person).await;

        let download = click_until(&admin, &session, |files| files["downloads"][0]["id"].as_u64()).await;
        let listed = tool(&admin, &session, "list_files", json!({})).await.expect("list_files");
        assert!(listed["files"].is_array() && listed["downloads"].is_array(), "{listed}");
        assert_eq!(listed["downloads"][0]["name"], "[redacted].dat", "{listed}");
        let saved =
            tool(&admin, &session, "save_download", json!({"download": download})).await.expect("save_download");
        assert_eq!(saved["name"], "[redacted].dat", "{saved}");
        let url = saved["url"].as_str().expect("a URL").to_owned();
        let response = admin.http.get(&url).send().await.expect("the download's URL");
        assert_eq!(response.status().as_u16(), 200, "{url}");
        assert!(response.bytes().await.expect("the whole download").to_vec() == expected());

        let sent = tool(&admin, &session, "send_file", json!({"name": "x.bin", "size": 3})).await.expect("send_file");
        let stored = admin.http.put(sent["url"].as_str().expect("a URL")).body(vec![1, 2, 3]).send().await.unwrap();
        assert_eq!(stored.status().as_u16(), 200, "{sent}");

        person.close().await;
        admin.stop(&session).await;
        let defaults = json!({"downloads": "ask", "transfers": "ask"});
        admin.call(Method::PUT, "/api/agent-files", Some(defaults)).await.expect("the defaults");
    }

    /// A download the agent's click started belongs to the agent's lease: a person taking control is never offered it
    /// (their browser would fetch it at once), and it ends with that lease, so nobody is offered it once control is
    /// back with the agent either.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn the_agent_s_download_never_reaches_a_person_taking_control_and_ends_with_its_lease() {
        let admin = Admin::login().await;
        let session = admin.create(DOWNLOAD).await;
        admin.wait_title(&session, "Download").await;
        click_until(&admin, &session, |files| files["downloads"][0]["id"].as_u64()).await;

        let person = admin.watch(&session, 0).await;
        person.wait_lease(LeaseHolder::Agent).await;
        admin.take(&session, &person).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let offered = {
            let s = person.seen.lock().unwrap();
            !s.offers.is_empty() || !s.links.is_empty()
        };
        assert!(!offered, "the person taking control was offered the agent's download");
        admin.hand_back(&session, &person).await;
        person.wait_lease(LeaseHolder::Agent).await;
        tokio::time::sleep(Duration::from_secs(2)).await;
        let listed = tool(&admin, &session, "list_files", json!({})).await.expect("list_files");
        assert_eq!(listed["downloads"], json!([]), "the agent's download outlived its lease: {listed}");
        assert!(person.seen.lock().unwrap().offers.is_empty(), "the person was offered it after all");

        person.close().await;
        admin.stop(&session).await;
    }

    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn a_chats_files_go_through_its_own_container_and_their_urls_open_nothing_elsewhere() {
        let admin = Admin::login().await;
        let policy = json!({"downloads": "allow", "transfers": "allow"});
        admin.call(Method::PUT, "/api/agent-files", Some(policy)).await.expect("the permissions");
        let accounts = admin.get("/api/chat-accounts").await.expect("the accounts");
        for old in accounts["accounts"].as_array().unwrap().iter().filter(|a| a["name"] == "e2e chat files") {
            let path = format!("/api/chat-accounts/{}", old["id"].as_str().unwrap());
            admin.call(Method::DELETE, &path, None).await.expect("an earlier run's account goes");
        }
        let body = json!({"name": "e2e chat files", "product": "codex"});
        let created = admin.call(Method::POST, "/api/chat-accounts", Some(body)).await.expect("an account");
        let account = created["id"].as_str().unwrap().to_owned();
        let start = async |session: &str| {
            let path = format!("/api/sessions/{session}/chat");
            admin.call(Method::POST, &path, Some(json!({"account": account}))).await.expect("a chat");
            let container = format!("{INSTANCE}-{session}-runner");
            // Its forwarder up: a URL of nothing is answered, by the admin.
            let code = "curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:3129/";
            let up = until!(40, Duration::from_millis(250), {
                in_chat(&container, RUNNER, code, b"").1.starts_with(b"404").then_some(())
            });
            assert!(up.is_some(), "the chat's file route never answered");
            container
        };

        // A download: on its own loopback, byte-exact and once.
        let session = admin.create(DOWNLOAD).await;
        admin.wait_title(&session, "Download").await;
        let container = start(&session).await;
        let download = click_until(&admin, &session, |files| files["downloads"][0]["id"].as_u64()).await;
        let saved = chat_tool(&container, "save_download", json!({"download": download}));
        let url = saved["url"].as_str().expect("a URL").to_owned();
        let path = url.strip_prefix("http://127.0.0.1:3129").expect("on its own loopback").to_owned();
        // Its URL on the admin's own address opens nothing, and leaves it good where it belongs.
        let public = format!("{}{path}", admin.origin);
        assert_eq!(admin.http.get(&public).send().await.unwrap().status().as_u16(), 404);
        // The socket serves the runner's uid alone.
        let direct = format!("curl -fsS -o /dev/null --unix-socket /run/chat/mcp/files.sock 'http://chat{path}'");
        assert!(!in_chat(&container, "10008:10014", &direct, b"").0, "another uid got the file");
        let (got, received) = in_chat(&container, RUNNER, &format!("curl -fsS '{url}'"), b"");
        assert!(got && received == expected(), "the download arrived byte-exact ({} bytes)", received.len());
        assert!(!in_chat(&container, RUNNER, &format!("curl -fsS -o /dev/null '{url}'"), b"").0, "single use");
        admin.stop(&session).await;

        // A file sent to the page: from the chat's home, to the page's chooser.
        let session = admin.create(UPLOAD).await;
        admin.wait_title(&session, "Upload").await;
        let container = start(&session).await;
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i * 31 + (i >> 7)) as u8).collect();
        let name = "cover.png";
        let sent = chat_tool(&container, "send_file", json!({"name": name, "size": bytes.len()}));
        let url = sent["url"].as_str().expect("a URL").to_owned();
        let command = format!("cat > \"$HOME/{name}\" && curl -fsS -T \"$HOME/{name}\" '{url}'");
        let (stored, answered) = in_chat(&container, RUNNER, &command, &bytes);
        let answered = String::from_utf8_lossy(&answered).into_owned();
        assert!(stored, "the file's URL refused it: {answered}");
        let file = serde_json::from_str::<Value>(&answered).unwrap()["file"].as_u64().expect("its id");
        let request = click_until(&admin, &session, |files| files["chooser"]["request"].as_u64()).await;
        let chosen = chat_tool(&container, "choose_files", json!({"request": request, "files": [file]}));
        assert_eq!(chosen["chosen"], 1);
        let receipt = format!("chosen {name} {} {:08x}", bytes.len(), fnv1a(&bytes));
        let text = until!(40, Duration::from_millis(500), {
            let text = page_text(&admin, &session).await;
            text.contains(&receipt).then_some(text)
        });
        assert!(text.is_some(), "the page got the chat's file");

        admin.stop(&session).await;
        let defaults = json!({"downloads": "ask", "transfers": "ask"});
        admin.call(Method::PUT, "/api/agent-files", Some(defaults)).await.expect("the defaults");
        admin.call(Method::DELETE, &format!("/api/chat-accounts/{account}"), None).await.expect("the account goes");
        admin.clear().await;
        // The sessions' folders, which nothing but the uninstall removes: this test's own go with it.
        for kind in ["folder", "chats"] {
            let (_, kept) = common::docker(&["volume", "ls", "-q", "--filter", &format!("name={INSTANCE}-{kind}-")]);
            for volume in kept.lines().filter(|name| !name.is_empty()) {
                let _ = common::docker(&["volume", "rm", volume]);
            }
        }
    }

    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn the_agent_saves_a_download_once_allowed_and_gives_the_pages_chooser_a_file_it_sent() {
        let admin = Admin::login().await;
        let permit = |policy: Value| admin.call(Method::PUT, "/api/agent-files", Some(policy));
        permit(json!({"downloads": "ask", "transfers": "allow"})).await.expect("the permissions");

        // A download the agent starts waits for it, and the administrator is asked before the agent gets it.
        let session = admin.create(DOWNLOAD).await;
        admin.wait_title(&session, "Download").await;
        let download = click_until(&admin, &session, |files| files["downloads"][0]["id"].as_u64()).await;
        let asks = format!("/api/sessions/{session}/asks");
        let answering = async {
            let ask = until!(60, Duration::from_millis(250), {
                admin.call(Method::GET, &asks, None).await.ok().and_then(|a| a["asks"].get(0).cloned())
            })
            .expect("the administrator is asked");
            assert_eq!(
                (&ask["kind"], &ask["name"], &ask["size"]),
                (&json!("download"), &json!("relatório.dat"), &json!(300_000))
            );
            let answer = format!("{asks}/{}", ask["id"]);
            admin.call(Method::POST, &answer, Some(json!({"allow": true}))).await.expect("the answer");
        };
        let (saved, ()) =
            tokio::join!(tool(&admin, &session, "save_download", json!({"download": download})), answering);
        let url = saved.expect("save_download")["url"].as_str().expect("a URL").to_owned();
        let response = admin.http.get(&url).send().await.expect("the download's URL");
        assert_eq!(response.status().as_u16(), 200);
        let received = response.bytes().await.expect("the whole download").to_vec();
        assert!(received == expected(), "the download arrived byte-exact ({} bytes)", received.len());
        assert_eq!(admin.http.get(&url).send().await.unwrap().status().as_u16(), 404, "single use");

        // A file the agent sends goes into the browser, and to the page's chooser when the agent answers it.
        let session = admin.create(UPLOAD).await;
        admin.wait_title(&session, "Upload").await;
        let bytes: Vec<u8> = (0..200_000u32).map(|i| (i * 31 + (i >> 7)) as u8).collect();
        let sent = tool(&admin, &session, "send_file", json!({"name": "avatar.png", "size": bytes.len()})).await;
        let url = sent.expect("send_file")["url"].as_str().expect("a URL").to_owned();
        let stored = admin.http.put(&url).body(bytes.clone()).send().await.expect("the file's URL");
        assert_eq!(stored.status().as_u16(), 200);
        let file = stored.json::<Value>().await.unwrap()["file"].as_u64().expect("its id");
        let request = click_until(&admin, &session, |files| files["chooser"]["request"].as_u64()).await;
        let chosen = tool(&admin, &session, "choose_files", json!({"request": request, "files": [file]})).await;
        assert_eq!(chosen.expect("choose_files")["chosen"], 1);
        let receipt = format!("chosen avatar.png {} {:08x}", bytes.len(), fnv1a(&bytes));
        let text = until!(40, Duration::from_millis(500), {
            let text = page_text(&admin, &session).await;
            text.contains(&receipt).then_some(text)
        });
        assert!(text.is_some(), "the page got the agent's file");

        // Sending never stops for how many were sent (it once stopped at 32), and each one sent stays listed while the
        // browser has room for it.
        let mut ids = vec![file];
        for n in 0..40 {
            let sent = tool(&admin, &session, "send_file", json!({"name": format!("{n}.txt"), "size": 1})).await;
            let url = sent.expect("send_file")["url"].as_str().expect("a URL").to_owned();
            let stored = admin.http.put(&url).body(vec![b'a']).send().await.expect("the file's URL");
            assert_eq!(stored.status().as_u16(), 200, "file {n}");
            ids.push(stored.json::<Value>().await.unwrap()["file"].as_u64().expect("its id"));
        }
        let listed = tool(&admin, &session, "list_files", json!({})).await.expect("list_files");
        let listed: Vec<u64> = listed["files"].as_array().unwrap().iter().filter_map(|f| f["id"].as_u64()).collect();
        assert_eq!(listed, ids, "every file sent is listed");

        admin.stop(&session).await;

        // In a session whose uploads are off, the page's chooser closes at once, with no file.
        permit(json!({"downloads": "ask", "transfers": "ask"})).await.expect("the defaults");
        let session = admin.create_with(json!({"url": UPLOAD, "features": {"uploads": false}})).await;
        admin.wait_title(&session, "Upload").await;
        // Clicked again until the page, its listener attached, says so.
        let closed = until!(40, Duration::from_millis(500), {
            click_middle(&admin, &session).await;
            page_text(&admin, &session).await.contains("chooser closed").then_some(())
        });
        assert!(closed.is_some(), "the chooser closed with no file");
        admin.stop(&session).await;
    }
}
