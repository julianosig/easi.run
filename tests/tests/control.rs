//! Control, quiescence, epochs, and redaction (docs/design.md §3.6), through the running admin application with a
//! scripted agent (no model).

mod common;

use std::time::{Duration, Instant};

use common::{Admin, FIELD, TYPING as FIXTURE, Viewer, counts};
use display_protocol::{LeaseHolder, Message};
use serde_json::{Value, json};

async fn window(admin: &Admin, session: &str) -> (u64, u64) {
    admin.wait_windows(session, "the browser window", common::first_window).await
}

/// What the agent reads of the page now: its accessibility tree and the text field's value.
async fn observe(admin: &Admin, session: &str, (pid, window): (u64, u64)) -> String {
    let tree =
        admin.agent(session, "get_window_state", json!({"pid": pid, "window_id": window})).await.expect("a tree");
    let script = format!(
        "const app = await cua.getApp({{pid: {pid}, windowId: {window}}}); \
         const fields = await app.query({{role: 'entry', name: 'Type here'}}); return fields.map(f => f.value);"
    );
    let value = admin.agent(session, "run_script", json!({"script": script})).await.expect("the field's value");
    format!("{tree} {value}")
}

async fn sleep_script(admin: &Admin, session: &str, ms: u64) -> Result<Value, common::Refused> {
    let script = format!("await cua.sleep({ms}); return 'slept';");
    admin.agent(session, "run_script", json!({"script": script, "timeout_ms": 120000})).await
}

/// A `ms` sleep script on the agent, from a login of its own, in a task of its own.
async fn sleeping(session: &str, ms: u64) -> tokio::task::JoinHandle<Result<Value, common::Refused>> {
    let (admin, session) = (Admin::login().await, session.to_owned());
    tokio::spawn(async move { sleep_script(&admin, &session, ms).await })
}

/// A session of the typing fixture whose agent has just listed its window, and a viewer opened since, which watches:
/// the agent is using the session.
async fn setup() -> (Admin, String, Viewer, (u64, u64)) {
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    let target = window(&admin, &session).await;
    let person = admin.watch(&session, 0).await;
    person.wait_lease(LeaseHolder::Agent).await;
    (admin, session, person, target)
}

/// The middle of the typing fixture's square (200 pixels, 40 from the page's top right), which every key press flips
/// between black and white, and a point of the white page 20 pixels left of the square.
const FLAG: (u16, u16) = (1280 - 40 - 100, common::PAGE_TOP + 40 + 100);
const BESIDE: (u16, u16) = (1280 - 40 - 200 - 20, FLAG.1);

/// Whether the screen at `(x, y)` is white (`Some(true)`) or black, as the newest lossless tile over it shows it. The
/// compositor's background, a light wash, is neither.
fn shade(viewer: &Viewer, at: (u16, u16)) -> Option<bool> {
    let rgb = common::pixel(viewer, at)?;
    if rgb.iter().all(|&c| c > 252) {
        Some(true)
    } else if rgb.iter().all(|&c| c < 16) {
        Some(false)
    } else {
        None
    }
}

/// Waits until the square shows `white` on the white page beside it: the fixture drew it (the screen the compositor
/// shows before any window is its background, and a page loading is white all over).
async fn wait_flag(viewer: &Viewer, white: bool) {
    let shown = common::until!(600, Duration::from_millis(100), {
        (shade(viewer, BESIDE) == Some(true) && shade(viewer, FLAG) == Some(white)).then_some(())
    });
    assert!(shown.is_some(), "the square never turned {}", if white { "white" } else { "black" });
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_fresh_session_opens_holding_control_and_takes_input_at_once() {
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    // The page opens the session nobody holds and whose agent has done nothing: its viewer is given control at once.
    let person = admin.watch(&session, 0).await;
    let epoch = person.wait_lease(LeaseHolder::You).await;
    let told = person.seen.lock().unwrap().leases.clone();
    assert!(told.iter().all(|l| l.1 == LeaseHolder::You), "the viewer was told another holder first: {told:?}");
    // Its keys reach the page without a takeover: once the page has drawn its black square, each key press flips it.
    wait_flag(&person, false).await;
    person.type_keys(epoch, "a").await;
    wait_flag(&person, true).await;
    person.type_keys(epoch, "b").await;
    wait_flag(&person, false).await;
    // Holding control still blocks the agent, until the person gives it back.
    let blocked = admin.agent(&session, "list_windows", json!({})).await.expect_err("the agent is blocked");
    assert_eq!(blocked.0, 409);
    person.type_keys(epoch, "secret").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    admin.hand_back(&session, &person).await;
    // As after any takeover: what the person typed reaches the agent redacted in what it reads, and the agent sees
    // the screen again, in a picture that came whole.
    let received = counts(&admin, &session).await;
    assert_eq!(common::count(&received, "keys"), Some(8), "every key reached the page: {received}");
    let seen = observe(&admin, &session, window(&admin, &session).await).await;
    assert!(!seen.contains("secret") && seen.contains("[redacted]"), "the person's typing reached the agent: {seen}");
    let shot = admin.agent(&session, "get_desktop_state", json!({})).await.expect("the desktop's state");
    let content = shot["content"].as_array().filter(|_| shot["isError"] != true).expect("a result's content");
    let picture = content.iter().find(|i| i["type"] == "image").and_then(|i| i["data"].as_str());
    let png = picture.and_then(|data| base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).ok());
    // A PNG from its signature to its last chunk, which a mark put anywhere in it would have broken.
    let whole = |png: &Vec<u8>| png.starts_with(b"\x89PNG\r\n\x1a\n") && png.ends_with(b"IEND\xaeB`\x82");
    assert!(png.as_ref().is_some_and(whole), "no whole screenshot reached the agent: {shot}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_session_the_agent_has_just_used_opens_watching() {
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    window(&admin, &session).await;
    // An agent call has just ended: the viewer opens watching, and the agent goes on acting.
    let person = admin.watch(&session, 0).await;
    person.wait_lease(LeaseHolder::Agent).await;
    let told = person.seen.lock().unwrap().leases.clone();
    assert!(told.iter().all(|l| l.1 == LeaseHolder::Agent), "the viewer was given control: {told:?}");
    admin.agent(&session, "list_windows", json!({})).await.expect("the agent acts");
    // One take gives the person control.
    admin.take(&session, &person).await;
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_session_started_for_an_agent_opens_watching_though_its_agent_has_done_nothing() {
    let admin = Admin::login().await;
    let session = admin.create_with(json!({"url": FIXTURE, "agent": true})).await;
    let person = admin.watch(&session, 0).await;
    person.wait_lease(LeaseHolder::Agent).await;
    let told = person.seen.lock().unwrap().leases.clone();
    assert!(told.iter().all(|l| l.1 == LeaseHolder::Agent), "the viewer was given control: {told:?}");
    // The agent still sees the screen, as control never left it.
    let target = window(&admin, &session).await;
    let shot = admin.agent(&session, "get_desktop_state", json!({})).await.expect("the desktop's state");
    let content = shot["content"].as_array().filter(|_| shot["isError"] != true).expect("a result's content");
    assert!(content.iter().any(|i| i["type"] == "image"), "no screenshot reached the agent: {shot} {target:?}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn takeover_waits_for_the_in_flight_call_and_blocks_the_agent() {
    let (admin, session, person, target) = setup().await;
    let watcher = admin.watch(&session, 0).await;
    watcher.wait_lease(LeaseHolder::Agent).await;

    // A two-second agent command is in flight when the person asks for control.
    let started = Instant::now();
    let in_flight = sleeping(&session, 2000).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let granted = admin.take_control(&session, &person).await.expect("control is granted");
    let waited = started.elapsed();
    let answered = in_flight.await.unwrap().expect("the in-flight call completed");
    assert!(!answered["structuredContent"].is_null(), "the in-flight call answered: {answered}");
    assert!(waited >= Duration::from_millis(1900), "control was granted before the in-flight call ended ({waited:?})");
    let epoch = person.wait_lease(LeaseHolder::You).await;
    assert_eq!(granted["lease_epoch"].as_u64(), Some(u64::from(epoch)));
    watcher.wait_lease(LeaseHolder::Other).await;

    // No agent command runs while the person holds control.
    let blocked = admin.agent(&session, "list_windows", json!({})).await.expect_err("the agent is blocked");
    assert_eq!(blocked.0, 409);

    // Only the holder's input at the current epoch reaches the page: the watcher's and the holder's own at a stale epoch
    // do not. The page counts what it receives (the agent would read leaked text redacted, so text cannot tell).
    person.click(epoch, FIELD.0, FIELD.1).await;
    person.type_keys(epoch, "holder").await;
    watcher.click(epoch, FIELD.0, FIELD.1).await;
    watcher.type_keys(epoch, "watcher").await;
    person.click(epoch.wrapping_sub(2), FIELD.0, FIELD.1).await;
    person.type_keys(epoch.wrapping_sub(2), "stale").await;
    tokio::time::sleep(Duration::from_millis(500)).await;

    admin.give_back(&session, &person).await.expect("control is given back");
    let back = person.wait_lease(LeaseHolder::Agent).await;
    assert!(back > epoch, "give back moves to a newer epoch");
    let received = counts(&admin, &session).await;
    assert_eq!(
        (common::count(&received, "clicks"), common::count(&received, "keys")),
        (Some(1), Some(6)),
        "input without the lease reached the page: {received}"
    );
    let seen = observe(&admin, &session, target).await;
    // "holder" is six characters typed by the person: the agent sees it redacted, never in the clear.
    assert!(!seen.contains("holder"), "the person's typing reached the agent: {seen}");
    assert!(seen.contains("[redacted]"), "the field shows the redaction mark: {seen}");

    watcher.close().await;
    person.close().await;
    admin.stop(&session).await;
}

/// A text the agent is typing at a person's pace does not keep a person waiting: it stops where it is when they ask for
/// control, nothing of it comes after, and the agent goes on once they give control back.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_takeover_stops_a_text_the_agent_is_typing() {
    let (admin, session, person, (pid, window)) = setup().await;
    let ready = common::until!(40, Duration::from_millis(250), {
        let text = json!({"pid": pid, "window_id": window, "text": "a"});
        let typed = admin.agent(&session, "type_text", text).await.expect("an answer");
        (typed["isError"] != true).then_some(())
    });
    assert!(ready.is_some(), "the keyboard never reached the window");
    let typing = {
        let (admin, session) = (Admin::login().await, session.clone());
        // Some twelve seconds of typing.
        let text = json!({"pid": pid, "window_id": window, "text": "a".repeat(400)});
        tokio::spawn(async move { admin.agent(&session, "type_text", text).await })
    };
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!typing.is_finished(), "the text was not typed at a person's pace");
    let asked = Instant::now();
    admin.take_control(&session, &person).await.expect("control is granted");
    assert!(asked.elapsed() < Duration::from_secs(3), "the person waited {:?}", asked.elapsed());
    let answered = typing.await.unwrap().expect("the typing call answered: its agent was not stopped");
    assert_eq!(answered["isError"], true, "the text was said to be typed whole: {answered}");
    person.wait_lease(LeaseHolder::You).await;
    let keys = async || {
        admin.hand_back(&session, &person).await;
        let keys = common::count(&counts(&admin, &session).await, "keys").expect("a count");
        admin.take(&session, &person).await;
        keys
    };
    let typed = keys().await;
    assert!((10..300).contains(&typed), "{typed} keys");
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(keys().await, typed, "keys came after the takeover");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_command_that_never_answers_ends_with_the_agent_killed_and_proven_stopped() {
    let (admin, session, person, _) = setup().await;
    let stuck = sleeping(&session, 100_000).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let started = Instant::now();
    admin.take_control(&session, &person).await.expect("control is granted once the agent is proven stopped");
    let waited = started.elapsed();
    assert!(waited >= Duration::from_secs(5) && waited < Duration::from_secs(30), "quiescence bound: {waited:?}");
    assert!(stuck.await.unwrap().is_err(), "the stuck command did not complete; it ended with the agent");
    person.wait_lease(LeaseHolder::You).await;
    // Give back restarts a fresh agent that acts again.
    admin.give_back(&session, &person).await.expect("give back restarts the agent");
    person.wait_lease(LeaseHolder::Agent).await;
    window(&admin, &session).await;
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn the_lease_is_revoked_when_its_holder_disconnects() {
    let (admin, session, person, _) = setup().await;
    let watcher = admin.watch(&session, 0).await;
    watcher.wait_lease(LeaseHolder::Agent).await;
    admin.take_control(&session, &person).await.expect("control");
    let held = watcher.wait_lease(LeaseHolder::Other).await;
    person.close().await;
    let after = watcher.wait_lease(LeaseHolder::Agent).await;
    assert!(after > held);
    admin.agent(&session, "list_windows", json!({})).await.expect("the agent acts again");
    watcher.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn give_back_follows_a_64_kib_paste_and_a_full_redaction_set_hides_what_the_agent_reads() {
    let (admin, session, person, _) = setup().await;
    // Printable text of no repeated stretch, as large as a paste may be.
    let paste = |mut seed: u64| -> String {
        (0..64 * 1024)
            .map(|_| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                char::from(b'!' + ((seed >> 33) % 94) as u8)
            })
            .collect()
    };
    let epoch = admin.take(&session, &person).await;
    person.send(Message::Clipboard { lease_epoch: epoch, text: paste(0) }).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    admin.give_back(&session, &person).await.expect("give back after a 64 KiB paste");
    person.wait_lease(LeaseHolder::Agent).await;
    let read = admin.agent(&session, "list_windows", json!({})).await.expect("a result");
    assert_ne!(read["isError"], true, "{read}");
    // More than the set holds: give back still goes on, and nothing the agent reads is passed on.
    let epoch = admin.take(&session, &person).await;
    for seed in 1..9 {
        person.send(Message::Clipboard { lease_epoch: epoch, text: paste(seed) }).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    admin.give_back(&session, &person).await.expect("give back with a full set");
    person.wait_lease(LeaseHolder::Agent).await;
    let read = admin.agent(&session, "list_windows", json!({})).await.expect("a result");
    assert_eq!(read["isError"], true, "{read}");
    assert!(read.to_string().contains("[redacted]"), "{read}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_modified_watcher_injects_nothing_and_a_revoked_lease_is_refused() {
    let (admin, session, person, _) = setup().await;
    loaded(&admin, &session).await;
    let before = counts(&admin, &session).await;
    assert!(before.contains("moves 0 clicks 0 keys 0 pastes 0 wheels 0"), "{before}");
    // A watcher with its client-side guard removed sends every kind of input at every plausible epoch.
    let watcher = admin.watch(&session, 0).await;
    let epoch = watcher.wait_lease(LeaseHolder::Agent).await;
    for e in [0, epoch, epoch + 1, epoch + 2, u32::MAX] {
        watcher.click(e, FIELD.0, FIELD.1).await;
        watcher.type_keys(e, "abc").await;
        watcher.send(Message::Wheel { lease_epoch: e, x: 600, y: 400, dx: 0, dy: 120 }).await;
        watcher.send(Message::Clipboard { lease_epoch: e, text: "pasted".into() }).await;
    }
    tokio::time::sleep(Duration::from_millis(800)).await;
    let after = counts(&admin, &session).await;
    assert!(after.contains("moves 0 clicks 0 keys 0 pastes 0 wheels 0"), "a watcher's input reached the page: {after}");
    // A message the protocol does not know (a "resize") closes that viewer's stream; the screen keeps its size.
    let configs = watcher.seen.lock().unwrap().configs;
    watcher.send_raw(vec![0x7e, 0, 5, 0, 3]).await;
    watcher.wait_for("the stream's end after an unknown message", |s| s.closed.then_some(())).await;
    assert_eq!(watcher.seen.lock().unwrap().configs, configs, "the screen was reconfigured");

    // The holder's input reaches the page; after give back, the same epoch is refused.
    let held = admin.take(&session, &person).await;
    person.click(held, FIELD.0, FIELD.1).await;
    person.type_keys(held, "ok").await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    admin.hand_back(&session, &person).await;
    let granted = counts(&admin, &session).await;
    let clicks_keys = |counters: &str| (common::count(counters, "clicks"), common::count(counters, "keys"));
    assert_eq!(clicks_keys(&granted), (Some(1), Some(2)), "the holder's input reached the page: {granted}");
    person.click(held, FIELD.0, FIELD.1).await;
    person.type_keys(held, "late").await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    let revoked = counts(&admin, &session).await;
    assert_eq!(clicks_keys(&revoked), (Some(1), Some(2)), "input after revocation reached the page: {revoked}");
    person.close().await;
    admin.stop(&session).await;
}

/// Waits until the page has loaded and drawn: its counters reach the accessibility tree.
async fn loaded(admin: &Admin, session: &str) {
    let shown = common::until!(60, Duration::from_millis(500), {
        counts(admin, session).await.contains("pastes 0").then_some(())
    });
    assert!(shown.is_some(), "the page never showed its counters");
}

/// Waits for a cursor message with `shape` after `from` messages of the log.
async fn cursor_shape(viewer: &Viewer, from: usize, shape: u8) {
    let shown = common::until!(60, Duration::from_millis(100), {
        let came = |log: &[(_, Message)]| {
            log.iter().skip(from).any(|(_, m)| matches!(m, Message::Cursor { shape: s, .. } if *s == shape))
        };
        viewer.look(came).then_some(())
    });
    if shown.is_some() {
        return;
    }
    let seen: Vec<(u8, usize)> = viewer.look(|log| {
        let cursor = |(_, m): &(_, Message)| match m {
            Message::Cursor { shape, image, .. } => Some((*shape, image.len())),
            _ => None,
        };
        log.iter().filter_map(cursor).collect()
    });
    panic!("no cursor with shape {shape} arrived; cursors seen (shape, image bytes): {seen:?}");
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn the_pointer_shape_follows_the_page_under_the_holders_pointer() {
    let (admin, session, person, _) = setup().await;
    loaded(&admin, &session).await;
    let watcher = admin.watch(&session, 0).await;
    let held = admin.take(&session, &person).await;
    let from = watcher.logged();
    let pointer = |x, y| person.pointer(held, display_protocol::PointerKind::Move, x, y);
    // Over the text field Chromium shows the text cursor (shape 9); over the empty page, the default arrow (1).
    pointer(FIELD.0, FIELD.1).await;
    cursor_shape(&watcher, from, 9).await;
    let from = watcher.logged();
    pointer(640, 600).await;
    cursor_shape(&watcher, from, 1).await;
    watcher.close().await;
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn the_holders_clipboard_pastes_once_and_the_agent_reads_it_redacted() {
    let (admin, session, person, target) = setup().await;
    loaded(&admin, &session).await;
    let held = admin.take(&session, &person).await;
    person.click(held, FIELD.0, FIELD.1).await;
    person.send(Message::Clipboard { lease_epoch: held, text: "Paste me 1".into() }).await;
    tokio::time::sleep(Duration::from_millis(800)).await;
    admin.hand_back(&session, &person).await;
    let after = counts(&admin, &session).await;
    assert_eq!(common::count(&after, "pastes"), Some(1), "the page saw exactly one paste: {after}");
    let seen = observe(&admin, &session, target).await;
    assert!(!seen.contains("Paste me 1"), "the agent read the pasted text: {seen}");
    assert!(seen.contains("[redacted]") && !seen.contains("[redacted][redacted]"), "one redacted paste: {seen}");
    // Giving control back cleared the clipboard: the agent's own Ctrl+V reaches the page and pastes nothing.
    let before = common::count(&after, "keys").expect("a key count");
    common::agent_ctrl(&admin, &session, target, "v", before).await;
    let seen = observe(&admin, &session, target).await;
    assert!(!seen.contains("[redacted][redacted]"), "the paste was replayed after give back: {seen}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_long_paste_arrives_whole_and_what_the_page_copies_reaches_the_holder_alone() {
    let (admin, session, person, _) = setup().await;
    loaded(&admin, &session).await;
    let watcher = admin.watch(&session, 0).await;
    let held = admin.take(&session, &person).await;
    person.click(held, FIELD.0, FIELD.1).await;
    // Far more than a pipe holds at once: the browser reads it in pieces, and all of it arrives.
    let text: String = (0..50_000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
    person.send(Message::Clipboard { lease_epoch: held, text: text.clone() }).await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    // The person selects the field and copies it: the text comes back to the holder, at its lease epoch, whole (so the
    // paste arrived whole too).
    use display_protocol::keys::{C, LEFTCTRL};
    const A: u16 = 30;
    for code in [A, C] {
        person.chord(held, &[LEFTCTRL, code]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    person.wait_for("the page's copy", |s| (!s.copied.is_empty()).then_some(())).await;
    let copied = person.seen.lock().unwrap().copied.clone();
    assert_eq!(copied.len(), 1, "one copy reached the holder");
    assert_eq!(copied[0].0, held);
    assert!(copied[0].1 == text, "the copied text is the field's ({} bytes)", copied[0].1.len());
    assert!(watcher.seen.lock().unwrap().copied.is_empty(), "a watcher received what the page copied");
    watcher.close().await;
    person.close().await;
    admin.stop(&session).await;
}

/// The document row shown at screen row `y` of the wheel fixture, from the newest lossless tile that covers its strip.
fn document_row(viewer: &Viewer, y: u16) -> Option<u32> {
    let [r, g, b] = common::pixel(viewer, (8, y))?;
    (b == 128).then(|| u32::from(r) << 8 | u32::from(g))
}

/// How far the page has scrolled once it settles: the row at screen row 400, unchanged for a second.
async fn settled_scroll(viewer: &Viewer) -> i64 {
    let (mut last, mut since) = (None, Instant::now());
    for _ in 0..200 {
        let now = document_row(viewer, 400);
        if now != last {
            (last, since) = (now, Instant::now());
        } else if now.is_some() && since.elapsed() >= Duration::from_secs(1) {
            return i64::from(now.unwrap()) - i64::from(400 - common::PAGE_TOP);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the page never settled (last row {last:?})");
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_wheel_scrolls_the_page_by_its_pixels() {
    let admin = Admin::login().await;
    let session = admin.create("https://fixture.bench/wheel.html").await;
    // A fresh session: the viewer opens holding control.
    let person = admin.watch(&session, 0).await;
    let epoch = person.wait_lease(LeaseHolder::You).await;
    assert_eq!(settled_scroll(&person).await, 0, "the page starts at the top");
    // One mouse-wheel notch as Chromium reports it, then a trackpad's run of small deltas, then a step back up.
    let mut expected = 0;
    for (steps, dy) in [(1, 100), (40, 5), (3, -37)] {
        for _ in 0..steps {
            person.send(Message::Wheel { lease_epoch: epoch, x: 640, y: 400, dx: 0, dy }).await;
            tokio::time::sleep(Duration::from_millis(16)).await;
        }
        expected += steps * i64::from(dy);
        let settled = settled_scroll(&person).await;
        if settled != expected {
            // Once in some two hundred runs beside the other suites the last events changed nothing, for a cause not
            // found (170 runs beside them since, and 25 alone, all passed): what would say why, when it happens again.
            let lease = person.lease();
            tokio::time::sleep(Duration::from_secs(3)).await;
            let later = settled_scroll(&person).await;
            let display = format!("{}-{session}-display", common::INSTANCE);
            let (_, logs) = common::docker(&["logs", "--tail", "300", &display]);
            let said: Vec<&str> = logs.lines().filter(|l| !l.contains("calloop") && !l.contains("Svt[")).collect();
            let _ = admin.give_back(&session, &person).await;
            let windows = admin.agent(&session, "list_windows", json!({})).await;
            let windows = windows.map(|w| w["structuredContent"]["windows"].to_string());
            panic!(
                "after {steps} wheel events of {dy} px the page is at {settled}, not {expected}; the lease was \
                 {lease:?}, sent at {epoch}; three seconds later the page is at {later}; its windows: {windows:?}; \
                 the display said: {}",
                said.join(" | ")
            );
        }
    }
    admin.stop(&session).await;
}

/// With two windows, `inspect_page` reads the one on top, though each thinks its page is visible.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn inspecting_a_page_reads_the_window_on_top() {
    use display_protocol::keys::{ENTER, N};
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    observe(&admin, &session, window(&admin, &session).await).await;
    let person = admin.watch(&session, 0).await;
    let held = admin.take(&session, &person).await;
    ctrl(&person, held, N).await;
    admin.hand_back(&session, &person).await;
    admin.wait_windows(&session, "a second window, which Ctrl+N opens,", |w| (w.len() == 2).then_some(())).await;
    let held = admin.take(&session, &person).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    person.type_keys(held, "https://fixture.bench/inspect.html").await;
    person.chord(held, &[ENTER]).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    admin.hand_back(&session, &person).await;
    for _ in 0..12 {
        let read = admin.agent(&session, "inspect_page", json!({"selector": "title"})).await.expect("the page");
        assert_eq!(read["structuredContent"]["title"], "Inspect", "{read}");
    }
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_new_window_shows_on_top_and_closing_it_returns_to_the_page() {
    use display_protocol::keys::{N, W};
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    // The page has loaded and the window is active before the person types.
    let page = window(&admin, &session).await;
    observe(&admin, &session, page).await;
    let person = admin.watch(&session, 0).await;
    let held = admin.take(&session, &person).await;
    ctrl(&person, held, N).await;
    admin.hand_back(&session, &person).await;
    // The key was delivered while the person held control; Chrome may map the window only after give back.
    admin.wait_windows(&session, "a second window, which Ctrl+N opens,", |w| (w.len() == 2).then_some(())).await;
    // The agent's input for the window now under it is refused rather than sent to the one on top.
    let (pid, id) = page;
    let typed = admin.agent(&session, "type_text", json!({"pid": pid, "window_id": id, "text": "x"})).await;
    assert!(typed.as_ref().is_ok_and(|typed| typed.to_string().contains("window-not-shown")), "{typed:?}");
    let held = admin.take(&session, &person).await;
    // The new window is the one on top and focused: closing it with the keyboard works, and the page is back.
    ctrl(&person, held, W).await;
    // A hand reaches the field before it clicks: the window just regained focus.
    person.pointer(held, display_protocol::PointerKind::Move, FIELD.0, FIELD.1).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    person.click(held, FIELD.0, FIELD.1).await;
    person.type_keys(held, "abc").await;
    // The input travels the stream before control is given back, which would drop what is still on its way.
    tokio::time::sleep(Duration::from_secs(1)).await;
    admin.hand_back(&session, &person).await;
    admin
        .wait_windows(&session, "the page's window alone, once Ctrl+W closes the new one,", |w| {
            (w.len() == 1).then_some(())
        })
        .await;
    let seen = observe(&admin, &session, window(&admin, &session).await).await;
    assert!(seen.contains("abc"), "the page's field took the keys again: {seen}");
    person.close().await;
    admin.stop(&session).await;
}

/// Presses Ctrl+`key` as a hand would, a few tens of milliseconds apart, and gives the browser two seconds.
async fn ctrl(person: &Viewer, held: u32, key: u16) {
    use display_protocol::keys::LEFTCTRL;
    for (code, down) in [(LEFTCTRL, true), (key, true), (key, false), (LEFTCTRL, false)] {
        person.key(held, code, down).await;
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
}

/// The title of the window the agent lists first.
async fn title(admin: &Admin, session: &str) -> String {
    let result = admin.agent(session, "list_windows", json!({})).await.expect("a list");
    result["structuredContent"]["windows"][0]["title"].as_str().unwrap_or_default().to_owned()
}

/// The viewport size a title of the size fixture shows (`size WxH - Google Chrome`), once its script has run.
fn size_of(title: &str) -> Option<&str> {
    let size = title.strip_prefix("size ")?.split_whitespace().next()?;
    let (w, h) = size.split_once('x')?;
    (w.parse::<u16>().is_ok() && h.parse::<u16>().is_ok()).then_some(size)
}

/// The first window's title once its size satisfies `wanted`, or the last title seen after ten seconds: the page reports
/// each size it is given as the browser draws at it, so a resize may pass through others (slower on a loaded host).
async fn title_once(admin: &Admin, session: &str, wanted: impl Fn(&str) -> bool) -> String {
    let mut last = String::new();
    common::until!(40, Duration::from_millis(250), {
        last = title(admin, session).await;
        size_of(&last).is_some_and(&wanted).then_some(())
    });
    last
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_page_goes_fullscreen_and_back() {
    use display_protocol::keys::F11;
    let admin = Admin::login().await;
    let session = admin.create("https://fixture.bench/size.html").await;
    // The page's window alone: Chrome's notices of its first seconds are windows of their own, which hold the keyboard
    // (a key pressed meanwhile reaches them, not the page). And shown by the display, which its title says once it
    // ends with the application's name in brackets: the driver lists a window a moment before that (about a quarter of a second,
    // in half the sessions), and until the display shows a window the keyboard is on none. Of the keys pressed at
    // once in a window listed so, 2 of 48 changed nothing; of those pressed in one that was shown, none of 86.
    let maximized = admin
        .wait_windows(&session, "the size page's window alone, and shown", |windows| match windows {
            [w] => w["title"]
                .as_str()
                .filter(|t| size_of(t).is_some() && t.contains(" [") && t.ends_with(']'))
                .map(str::to_owned),
            _ => None,
        })
        .await;
    assert!(maximized.starts_with("size 1280x"), "{maximized}");
    let maximized = size_of(&maximized).unwrap().to_owned();
    let person = admin.watch(&session, 0).await;
    let press = |code, wanted: String| {
        let person = &person;
        let admin = &admin;
        let session = &session;
        async move {
            let held = admin.take(session, person).await;
            let from = person.logged();
            person.key(held, code, true).await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            person.key(held, code, false).await;
            // Given back only once the browser has redrawn for the key (the page itself is still): a lease change
            // drops the input still on its way.
            person
                .wait_for("the browser's redraw for the key", |s| {
                    s.log[from..].iter().any(|(_, m)| matches!(m, Message::Tiles { .. })).then_some(())
                })
                .await;
            admin.hand_back(session, person).await;
            title_once(admin, session, |size| size == wanted).await
        }
    };
    let full = press(F11, "1280x800".to_owned()).await;
    assert!(full.starts_with("size 1280x800"), "fullscreen covers the screen: {full}");
    let back = press(F11, maximized.clone()).await;
    assert_eq!(size_of(&back), Some(maximized.as_str()), "leaving fullscreen returns to the maximized window: {back}");
    person.close().await;
    admin.stop(&session).await;
}

/// A site's permission prompt (Chrome draws it in a subsurface above the page) shows, and the person answers it: here,
/// a position request, which Chrome's own provider answers with where the browser's traffic leaves from.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_permission_prompt_shows_and_the_person_answers_it() {
    let admin = Admin::login().await;
    let session = admin.create("https://fixture.bench/geolocation.html").await;
    let (pid, id) = window(&admin, &session).await;
    // The agent asks for the position; the prompt's buttons are read, not clicked, so the person's click decides.
    let script = format!(
        "const app = await cua.getApp({{pid: {pid}, windowId: {id}}}); await app.click({{role: 'button', name: 'Locate'}}); \
         for (let i = 0; i < 20; i++) {{ await cua.sleep(500); \
           const b = (await app.query({{role: 'button'}})).find(x => x.label === 'Permitir desta vez'); if (b) return b.frame; }} \
         return null;"
    );
    let found = admin.agent(&session, "run_script", json!({"script": script})).await.expect("the prompt's button");
    let frame = &found["structuredContent"]["value"];
    let (Some(x), Some(y), Some(w), Some(h)) =
        (frame["x"].as_u64(), frame["y"].as_u64(), frame["w"].as_u64(), frame["h"].as_u64())
    else {
        panic!("no prompt was shown: {found}");
    };
    let person = admin.watch(&session, 0).await;
    let held = admin.take(&session, &person).await;
    // The window sits at the output's origin, so the button's place in the window is its place on the screen.
    person.click(held, (x + w / 2) as u16, (y + h / 2) as u16).await;
    let script = format!(
        "for (let i = 0; i < 40; i++) {{ await cua.sleep(500); \
           const t = (await cua.listWindows({{pid: {pid}}})).map(w => w.title).join(' | '); \
           if (t.includes('position ') || t.includes('error ')) return t; }} return 'no answer';"
    );
    tokio::time::sleep(Duration::from_secs(1)).await;
    admin.hand_back(&session, &person).await;
    let answer = admin.agent(&session, "run_script", json!({"script": script, "timeout_ms": 60000})).await.unwrap();
    let title = answer["structuredContent"]["value"].as_str().unwrap_or_default().to_owned();
    // "position LAT LON accuracy METRES age MS": a real position, measured just now.
    let words: Vec<&str> = title.split_whitespace().collect();
    assert_eq!(words.first(), Some(&"position"), "{title}");
    let accuracy: f64 = words[4].parse().unwrap_or(0.0);
    let age: f64 = words[6].trim_end_matches(':').parse().unwrap_or(f64::MAX);
    assert!(accuracy > 0.0 && age < 10_000.0, "{title}");
    person.close().await;
    admin.stop(&session).await;
}

#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn the_agent_s_screen_is_recorded_while_it_holds_control_and_never_while_a_person_does() {
    let admin = Admin::login().await;
    let session = admin.create(FIXTURE).await;
    let target = window(&admin, &session).await;
    observe(&admin, &session, target).await;
    // Within a segment's span, the replay has one, which starts from a whole picture.
    let path = format!("/api/sessions/{session}/replay");
    let index = common::until!(60, Duration::from_millis(500), {
        admin.get(&path).await.ok().filter(|i| i["segments"].as_array().is_some_and(|s| !s.is_empty()))
    })
    .expect("a segment recorded within 30 s");
    let started = index["started"].as_u64().expect("when it started");
    let raw = admin
        .http
        .get(format!("{}{path}/0", admin.origin))
        .header("cookie", &admin.cookie)
        .send()
        .await
        .expect("the segment");
    assert_eq!(raw.headers()["cache-control"], "no-store");
    let segment = common::replay_records(&raw.bytes().await.expect("its bytes"));
    let messages: Vec<Message> = segment
        .iter()
        .filter(|(_, kind, _)| *kind == 0)
        .map(|(_, _, bytes)| {
            Message::decode(bytes, display_protocol::Direction::ServerToClient).expect("a display message")
        })
        .collect();
    assert!(matches!(messages.first(), Some(Message::Config { .. })), "it starts with the configuration");
    assert!(
        messages.iter().any(|m| matches!(m, Message::Video { keyframe: true, .. })),
        "and the whole picture, as one video"
    );
    assert!(!messages.iter().any(|m| matches!(m, Message::Tiles { .. })), "no tiles: what is kept is the video");

    // A person takes control: nothing is recorded while they have it; given back, it records again.
    let now =
        || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 - started;
    let person = admin.watch(&session, 0).await;
    admin.take(&session, &person).await;
    let taken = now();
    tokio::time::sleep(Duration::from_secs(13)).await;
    admin.give_back(&session, &person).await.expect("given back");
    let given = now();
    observe(&admin, &session, target).await;
    let after = common::until!(60, Duration::from_millis(500), {
        admin
            .get(&path)
            .await
            .ok()
            .filter(|i| i["segments"].as_array().is_some_and(|s| s.iter().any(|s| s["end"].as_u64() > Some(given))))
    })
    .expect("recording again once given back");
    for segment in after["segments"].as_array().expect("its segments") {
        let (start, end) = (segment["start"].as_u64().unwrap(), segment["end"].as_u64().unwrap());
        assert!(
            end <= taken + 1500 || start + 1500 >= given,
            "recorded while a person had control ({taken}..{given} ms): {after}"
        );
    }
    admin.stop(&session).await;
}

/// A picture of the replay, decoded: its pixels as RGB, its width and height.
fn decoded(jpeg: &str) -> (Vec<u8>, usize, usize) {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(jpeg).expect("base64");
    let options =
        zune_core::options::DecoderOptions::default().jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::RGB);
    let mut decoder = zune_jpeg::JpegDecoder::new_with_options(zune_core::bytestream::ZCursor::new(&bytes), options);
    let rgb = decoder.decode().expect("a JPEG");
    let info = decoder.info().expect("its size");
    (rgb, usize::from(info.width), usize::from(info.height))
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64
}

/// The replay as still pictures (`/replay/frames`): the screen at each instant asked, before and after the agent's
/// click changed the page, with the agent's arrow where it clicked; while the session runs, what is not sealed yet is
/// left to a later call; a query out of bounds is refused, and a session with no replay has none.
#[tokio::test]
#[ignore = "needs the bench stack: scripts/e2e.sh"]
async fn a_replay_is_given_as_pictures_of_the_screen_at_the_instants_asked() {
    let admin = Admin::login().await;
    let session = admin.create("https://fixture.bench/frames.html").await;
    admin.wait_title(&session, "Frames").await;
    let (pid, window) = window(&admin, &session).await;
    // Once the recorder sealed its first segment, a busy host's late start is behind: the range starts after it.
    let deadline = std::time::Instant::now() + Duration::from_secs(60);
    loop {
        let index = admin.get(&format!("/api/sessions/{session}/replay")).await.expect("the replay's index");
        if index["segments"].as_array().is_some_and(|s| !s.is_empty()) {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "no segment sealed: {index}");
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let before = now_ms();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let target = json!({"pid": pid, "window_id": window});
    admin.agent(&session, "get_window_state", target.clone()).await.expect("the window read");
    let clicking = now_ms();
    let click = json!({"pid": pid, "window_id": window, "x": 300, "y": 300});
    let answer = admin.agent(&session, "click", click).await.expect("the agent's click");
    assert_ne!(answer["isError"], true, "{answer}");
    let clicked = now_ms();
    // Where on the screen it clicked, as the driver resolved it.
    let point = &answer["structuredContent"]["screen_point"];
    let (Some(click_x), Some(click_y)) = (point[0].as_f64(), point[1].as_f64()) else { panic!("no point: {answer}") };
    tokio::time::sleep(Duration::from_secs(3)).await;
    let path = format!("/api/sessions/{session}/replay/frames");

    // While it runs, the answer goes as far as what is sealed, and says where to ask again from.
    let live = admin.get(&format!("{path}?from={before}&to={}&fps=1", before + 60_000)).await.expect("an answer");
    let until = live["available_until"].as_u64().expect("up to when it can tell");
    let next = live["next_at"].as_u64().expect("where to ask again");
    assert!(next >= until.min(before) && next < before + 60_000, "{live}");
    for (query, why) in [
        (format!("from={before}&to={before}&fps=1"), "from comes before to"),
        (format!("from={before}&to={}&fps=1", before + 600_001), "at most 10 minutes"),
        (format!("from={before}&to={}&fps=6", before + 1000), "fps is from"),
        (format!("to={}&fps=1", before + 1000), "from is missing"),
    ] {
        let refused = admin.get(&format!("{path}?{query}")).await.expect_err(&query);
        assert_eq!(refused.0, 400, "{query}: {refused:?}");
        assert!(refused.1.contains(why), "{query}: {refused:?}");
    }

    // Stopped, the run's replay is whole: each second of it as a picture.
    admin.stop(&session).await;
    let stopped = now_ms();
    let answer = admin.get(&format!("{path}?from={before}&to={stopped}&fps=1")).await.expect("the pictures");
    assert_eq!(answer["next_at"], Value::Null, "{}", answer["gaps"]);
    let frames = answer["frames"].as_array().expect("its pictures");
    // Each second a picture, but where the recorder had nothing (one it started again): there the answer says so.
    let gaps = answer["gaps"].as_array().expect("its gaps");
    let in_gap = |at: u64| gaps.iter().any(|g| g["from"].as_u64().unwrap() <= at && at < g["to"].as_u64().unwrap());
    let framed: Vec<u64> = frames.iter().map(|f| f["at"].as_u64().unwrap()).collect();
    for at in (before..stopped).step_by(1000) {
        assert!(framed.contains(&at) != in_gap(at), "at {at}: a picture or a gap, and not both: {}", answer["gaps"]);
    }
    let color = |rgb: &[u8], w: usize, x: usize, y: usize| {
        [rgb[(y * w + x) * 3], rgb[(y * w + x) * 3 + 1], rgb[(y * w + x) * 3 + 2]]
    };
    let near = |got: [u8; 3], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 32);
    let (mut four, mut amber, mut arrows) = (0, 0, 0);
    for frame in frames {
        let (at, captured) = (frame["at"].as_u64().unwrap(), frame["captured_at"].as_u64().unwrap());
        assert!(captured <= at, "{at} shows a picture recorded at {captured}");
        let (rgb, w, h) = decoded(frame["jpeg"].as_str().unwrap());
        assert!(w <= 1280 && w * 800 == h * 1280, "{w}x{h}: the screen's shape, at most 1280 wide");
        // Screen pixels at this picture's scale.
        let at_screen = |x: usize, y: usize| color(&rgb, w, x * w / 1280, y * w / 1280);
        if at < clicking {
            let quarters = [
                (200, 250, [220, 30, 30]),
                (900, 250, [30, 160, 60]),
                (200, 650, [40, 70, 220]),
                (900, 650, [250, 250, 250]),
            ];
            for (x, y, want) in quarters {
                assert!(near(at_screen(x, y), want), "at {at}, ({x}, {y}) is {:?}, not {want:?}", at_screen(x, y));
            }
            four += 1;
        } else if at > clicked + 1500 {
            assert!(
                near(at_screen(900, 650), [245, 158, 11]),
                "at {at}, the page is not amber: {:?}",
                at_screen(900, 650)
            );
            amber += 1;
            // The agent's arrow, 28 pixels high whatever the scale, its tip where it clicked.
            let tip = ((click_x * w as f64 / 1280.0) as usize, (click_y * w as f64 / 1280.0) as usize);
            if near(color(&rgb, w, tip.0 + 7, tip.1 + 6), [0x24, 0x57, 0xf5]) {
                arrows += 1;
            }
        }
    }
    assert!(four >= 1 && amber >= 1, "{four} pictures before the click, {amber} after it");
    assert_eq!(arrows, amber, "every picture after the click shows the agent's arrow where it clicked");
    // Before the session: nothing recorded there.
    let earlier = admin.get(&format!("{path}?from={}&to={}&fps=1", before - 120_000, before - 60_000)).await.unwrap();
    assert_eq!(earlier["frames"], json!([]));
    assert_eq!(earlier["gaps"], json!([{"from": before - 120_000, "to": before - 60_000}]));

    let none = admin.get(&format!("/api/sessions/nosuchsession/replay/frames?from={before}&to={stopped}&fps=1")).await;
    assert_eq!(none.expect_err("no such session").0, 404);
}

mod exclusive {
    use super::*;

    /// It restarts the bench admin, as an update does: no other test may run meanwhile.
    #[tokio::test]
    #[ignore = "needs the bench stack: scripts/e2e.sh"]
    async fn replays_and_timelines_outlast_a_restart_behind_the_password() {
        let admin = Admin::login().await;
        let stopped = admin.create(FIXTURE).await;
        let target = window(&admin, &stopped).await;
        observe(&admin, &stopped, target).await;
        let path = format!("/api/sessions/{stopped}/replay");
        let recorded = async |session: &str| {
            let path = format!("/api/sessions/{session}/replay");
            common::until!(40, Duration::from_millis(500), {
                admin.get(&path).await.ok().filter(|i| i["segments"].as_array().is_some_and(|s| !s.is_empty()))
            })
            .expect("a segment recorded");
        };
        recorded(&stopped).await;
        admin.stop(&stopped).await;
        // One still running as the admin goes: what it had kept stays too.
        let running = admin.create(FIXTURE).await;
        window(&admin, &running).await;
        recorded(&running).await;

        let (restarted, said) = common::docker(&["restart", "--time", "120", common::ADMIN_CONTAINER]);
        assert!(restarted, "the admin restarted: {said}");
        assert!(
            common::until!(120, Duration::from_secs(1), common::answers().await.then_some(())).is_some(),
            "it is back"
        );
        let admin = Admin::login().await;
        // The one that ran starts again, under another id: what it had kept stays under the one it had.
        let again = admin.resumed().await;
        assert!(again.iter().any(|s| s["was"] == json!([running])), "the session that ran started again: {again:?}");
        admin.clear().await;

        let runs = admin.get("/api/runs").await.expect("the runs");
        let kept = |id: &str| runs["runs"].as_array().unwrap().iter().any(|r| r["id"] == id);
        assert!(kept(&stopped) && kept(&running), "both are listed again: {runs}");
        assert_eq!(runs["locked"], 0, "the password opened them: {runs}");
        let timeline = admin.get(&format!("/api/sessions/{stopped}/timeline?after=0")).await.expect("its timeline");
        assert!(timeline["events"].as_array().is_some_and(|e| !e.is_empty()), "its events: {timeline}");
        assert!(timeline["stopped"].is_u64(), "and when it stopped: {timeline}");
        let index = admin.get(&path).await.expect("its replay");
        assert_eq!(index["recording"], false);
        let n = index["segments"][0]["n"].as_u64().expect("a segment");
        let raw = admin
            .http
            .get(format!("{}{path}/{n}", admin.origin))
            .header("cookie", &admin.cookie)
            .send()
            .await
            .expect("the segment");
        let segment = common::replay_records(&raw.bytes().await.expect("its bytes"));
        let messages: Vec<Message> = segment
            .iter()
            .filter(|(_, kind, _)| *kind == 0)
            .map(|(_, _, bytes)| {
                Message::decode(bytes, display_protocol::Direction::ServerToClient).expect("a message")
            })
            .collect();
        assert!(messages.iter().any(|m| matches!(m, Message::Video { keyframe: true, .. })), "it opens whole");

        for id in [&stopped, &running] {
            admin.call(reqwest::Method::DELETE, &format!("/api/runs/{id}"), None).await.expect("forgotten");
        }
        assert!(admin.get(&path).await.is_err(), "forgotten for good");
    }
}
