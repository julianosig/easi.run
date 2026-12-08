//! What the admin does around the driver's calls where the pinned driver cannot act under this display, and where it
//! tells the session's viewers the agent acts.
//!
//! - Text beyond printable ASCII, tab and newline, which the driver's injection client refuses: a `type_text` of it
//!   goes to the driver without its text, so the driver targets the call as it targets any (focusing the element, or
//!   clicking the point, the window's binding checked) and answers as for text; the display then types the text with
//!   its `u` line into the same target, the process the driver names its window by, as it types a person's, and the
//!   agent gets the driver's answer with the count of what was typed.
//! - A pause between characters (`delay_ms`), which the driver applies only to typing into the focused application: a
//!   window-targeted `type_text` that asks one is refused before the driver is asked, rather than typed at once as if
//!   the pause had been kept.
//! - A click by element whose element has no action the driver fires here (a menu item that only selects): the driver
//!   resolved the element, then falls back to an X11 pointer, which this container has none of. The admin clicks the
//!   centre of the element's frame in the last snapshot it relayed instead, and answers as the driver's click does.
//! - A click or scroll by window pixels that the driver refuses because its latest read of that very window (it names
//!   it) had no screenshot: it captures none under this display, whose windows it cannot place. The admin clicks or
//!   scrolls at that pixel of the window (and at an element's centre when a scroll by element falls back to X11). A
//!   window never read, read by another session, or not the one named, keeps the driver's refusal.
//! - A navigation or editing key (`delete`, `insert`, `home`, `end`, `pageup`, `pagedown`, and their aliases) in
//!   `press_key` or `hotkey`, or any key of `press_key` or `hotkey` into the focused application (`scope: "desktop"`
//!   with no process): the driver's injection client omits those six from its named-key whitelist, and into the
//!   focused application it asks for a foreground target that only `bring_to_front` (which this installation does not
//!   offer) sets. The admin sends the display's `k` or `h` line for that window's process, or, into the focused
//!   application, for the browser shown alone.
//!
//! Either click or scroll goes with the display's `c` or `s` line to the process the driver targets the window by,
//! which the display delivers only while that process's window is the one shown and what is under the point is its own.
//!
//! Each line goes on the display's injection link (see `inject`) under the rules of the agent's own lines, refused while
//! a person holds control, and only within the agent's call, which holds the agent's link: a takeover waits for it.
//!
//! Where the agent acts (a click's point, an element's centre, and for keys the last such place) goes to the session's
//! viewers alone, to draw the agent's cursor there: never into the composed picture, and never to the agent.

use std::collections::HashMap;
use std::path::PathBuf;

use display_protocol::MAX_TEXT;
use serde_json::{Value, json};
use tokio::sync::watch;

use crate::agent::CallError;

/// Element centres kept from the snapshots relayed: more than a walk returns (5 000 elements at most). Past it the
/// older snapshots' are dropped, whose tokens the driver has let go of by then.
const MAX_CENTRES: usize = 8192;
/// Snapshots whose process is kept: far more than the driver keeps (32), whose older tokens it has let go of.
const MAX_SNAPSHOTS: usize = 256;
/// What the driver answers a click by element that would need an X11 pointer.
const NO_X11: &str = "X11 connection failed";
/// The driver's refusal of a click by pixels with no screenshot of the window, and its reason when the window's latest
/// read had none.
const NO_SCREENSHOT: &str = "screenshot_context_missing";
const NO_SCREENSHOT_IN_READ: &str = "no_screenshot";
/// What the driver's injection client answers a key or hotkey name outside its whitelist, after focusing the target,
/// and what it answers `press_key` or `hotkey` into the focused application without `bring_to_front`.
const NO_INJECT_KEY: &str = "cua-compositor does not support key ";
const NO_INJECT_HOTKEY: &str = "cua-compositor does not support hotkey key ";
const NO_FOREGROUND_TARGET: &str = "foreground_unavailable: cua-compositor has no verified foreground target";
/// The path the display's own injection takes, as the driver names it in its answers.
const PATH: &str = "wayland_cua_compositor";

/// One session's: the display it injects into, what it learned of the snapshots, and where the agent last acted.
pub struct Assist {
    /// The display's stream socket.
    display: PathBuf,
    seen: std::sync::Mutex<Seen>,
    /// Where the agent last acted, in output pixels: each relay of the session watches it (see `relay`).
    place: watch::Sender<Option<(u16, u16)>>,
}

#[derive(Default)]
struct Seen {
    /// Each element token's frame centre, in output pixels: the driver rebases an element's frame onto the output.
    centres: HashMap<String, (f64, f64)>,
    /// The process each snapshot relayed was read of, by its id: what an element token's window is targeted by.
    pids: HashMap<String, u64>,
    /// The latest window and desktop screenshots' pixels per output pixel: the scale of the pixels the agent reads off
    /// each, which its window and desktop coordinates are in.
    window_scale: Option<f64>,
    desktop_scale: Option<f64>,
    last: Option<(f64, f64)>,
    /// The window a listing last showed alone with its process, as the driver listed it, and the display's number for
    /// the toplevel shown then (see [`Assist::listed`]).
    window: Option<(u64, Value)>,
}

/// How a call goes to the driver, and what follows its answer.
#[derive(Debug, PartialEq)]
pub enum Route {
    Driver,
    /// A `type_text` sent without this text, which the display types into the process `pid` (the driver's target for
    /// the window) once the driver targeted it.
    Text {
        text: String,
        pid: u64,
    },
    /// A `type_text` of such text longer than the display types at once, refused before the driver is asked anything.
    TooLong,
    /// A `type_text` into a window that asks a pause between characters, which nothing here keeps: refused likewise.
    NoPause,
}

impl Route {
    /// The answer a call of this route gets without the driver, if it gets one.
    pub fn refusal(&self) -> Option<Value> {
        let refusal = |why: String, structured: Value| json!({"content": [{"type": "text", "text": why}], "isError": true, "structuredContent": structured});
        match self {
            Route::TooLong => Some(refusal(
                format!(
                    "cua-compositor rejected the command: text-too-long (at most {MAX_TEXT} bytes of text beyond \
                     printable ASCII per call; type it in several)"
                ),
                json!({"code": "text_too_long", "max_bytes": MAX_TEXT}),
            )),
            Route::NoPause => Some(refusal(
                "delay_ms is not applied to text typed into a window here, which is sent at once: call type_text \
                 without delay_ms, in several calls if the page needs time between them"
                    .to_owned(),
                json!({"code": "delay_unsupported"}),
            )),
            Route::Driver | Route::Text { .. } => None,
        }
    }
}

impl Assist {
    /// The display's stream socket, where a line of the agent's own goes (see `Agent::close_window`).
    pub fn display(&self) -> &std::path::Path {
        &self.display
    }

    pub fn new(display: PathBuf) -> Assist {
        Assist { display, seen: std::sync::Mutex::default(), place: watch::Sender::new(None) }
    }

    /// Where the agent acts, from now on.
    pub fn places(&self) -> watch::Receiver<Option<(u16, u16)>> {
        self.place.subscribe()
    }

    /// The call's route, its `arguments` changed for it (a text the display types is taken out). Text goes to the
    /// display only for a call whose process is known: the one it names, or the one its element's snapshot was read of.
    pub fn route(&self, tool: &str, arguments: &mut Value) -> Route {
        if tool != "type_text" {
            return Route::Driver;
        }
        // What the driver would type of it: unless the call asks for it literally, without a trailing run of an agent's
        // own protocol closing tags (its `literal` argument), and with them the space they end (a `\r` included). The
        // driver drops them too, but looks again for each tag's opener in all that precedes it: what it gets has none.
        // As the driver reads it, which takes a string saying true (in any case, spaces around it) for true too.
        let literal = match arguments.get("literal") {
            Some(Value::Bool(literal)) => *literal,
            Some(Value::String(said)) => said.trim().eq_ignore_ascii_case("true"),
            _ => false,
        };
        if let Some(Value::String(text)) = arguments.get_mut("text")
            && !literal
        {
            let kept = without_protocol_tags(text).len();
            text.truncate(kept);
        }
        // The driver sends a window's text to the display whole, whatever pause the call asks: only into the focused
        // application, a desktop call that names no process either way it can, does it keep the pause.
        let focused = focused_desktop(arguments);
        let pause = arguments.get("delay_ms").and_then(Value::as_u64).is_some_and(|pause| pause > 0);
        if pause && !focused {
            return Route::NoPause;
        }
        if focused {
            // The driver types into the focused application itself, through its virtual keyboard, whatever the text.
            return Route::Driver;
        }
        let Some(pid) = self.pid(arguments) else { return Route::Driver };
        let Some(Value::String(text)) = arguments.get_mut("text") else { return Route::Driver };
        // What is left that the driver can type, nothing included, it types itself.
        if !beyond_driver(text) {
            return Route::Driver;
        }
        if text.len() > MAX_TEXT {
            return Route::TooLong;
        }
        Route::Text { text: std::mem::take(text), pid }
    }

    /// The process a call targets: the one it names, else the one its element's snapshot was read of.
    fn pid(&self, arguments: &Value) -> Option<u64> {
        let named = arguments.get("pid").or_else(|| arguments.pointer("/target/pid")).and_then(Value::as_u64);
        let snapshot = || {
            let token = arguments.get("element_token")?.as_str()?;
            let id = token.split_once(':')?.0;
            self.seen.lock().unwrap().pids.get(id).copied()
        };
        named.or_else(snapshot).filter(|pid| (1..=u64::from(u32::MAX)).contains(pid))
    }

    /// The answer the agent gets for its call: the driver's `result`, after what the route asks of the display, or in
    /// place of a refusal the display can do better. `arguments` are the call's as the agent sent them, for the tools
    /// that act at a place (see [`acts`]); `blocked` says whether a person holds control (or takes it).
    pub async fn answered(
        &self,
        blocked: impl Fn() -> bool,
        tool: &str,
        arguments: Option<&Value>,
        route: Route,
        result: Value,
    ) -> Result<Value, CallError> {
        let empty = Value::Null;
        let arguments = arguments.unwrap_or(&empty);
        let mut result = result;
        if !failed(&result) {
            if let Route::Text { text, pid } = route {
                let hex: String = text.bytes().map(|b| format!("{b:02x}")).collect();
                // The target the driver names a window by its process with, so the text goes nowhere else.
                if let Err(why) = self.inject(&blocked, format!("u root:{pid} {hex}")).await? {
                    return Ok(refused(&why));
                }
                result = typed(result, text.chars().count());
            }
        } else if tool == "click"
            && let Some(fallback) = self.fallback(arguments, &result)
            && let Some(button) = button(arguments)
        {
            let Fallback { pid, frame, at: (x, y), element } = fallback;
            let count = count(arguments);
            if let Err(why) = self.inject(&blocked, format!("c root:{pid} {frame} {x} {y} {count} {button}")).await? {
                return Ok(refused(&why));
            }
            result = clicked(arguments, (x, y), count, element);
        } else if tool == "scroll"
            && let Some(fallback) = self.fallback(arguments, &result)
            && let Some((direction, axis, value, ticks)) = scroll_motion(arguments)
        {
            let Fallback { pid, frame, at: (x, y), .. } = fallback;
            if let Err(why) =
                self.inject(&blocked, format!("s root:{pid} {frame} {x} {y} {ticks} {axis} {value}")).await?
            {
                return Ok(refused(&why));
            }
            result = scrolled(arguments, (x, y), direction, ticks);
        } else if matches!(tool, "press_key" | "hotkey")
            && let Some((line, answered_key)) = self.navigation_fallback(tool, arguments, &result).await
        {
            if let Err(why) = self.inject(&blocked, line).await? {
                return Ok(refused(&why));
            }
            result = answered_key;
        }
        if tool == "run_steps" {
            // `run_steps` attaches its closing `get_window_state` read even when a step failed (including the dialog
            // that stole focus, read automatically without `observe`), while `Call::new` keeps no arguments for it.
            let observed = result
                .pointer("/structuredContent/observation")
                .filter(|obs| obs["ok"].as_bool() == Some(true) && obs["tool"].as_str() == Some("get_window_state"));
            self.remember("get_window_state", arguments, observed.and_then(|obs| obs.get("state")));
        }
        if failed(&result) {
            return Ok(result);
        }
        if matches!(tool, "get_window_state" | "get_desktop_state") {
            self.remember(tool, arguments, result.get("structuredContent"));
        } else if let Some(at) = self.acted(tool, arguments, &result) {
            self.seen.lock().unwrap().last = Some(at);
            let clamp = |v: f64| v.round().clamp(0.0, f64::from(u16::MAX)) as u16;
            self.place.send_replace(Some((clamp(at.0), clamp(at.1))));
        }
        Ok(result)
    }

    /// What the display says of its browser and the window shown now, if it says.
    pub async fn shown(&self) -> Option<Shown> {
        Shown::parse(&crate::inject::send(&self.display, "w".to_owned()).await.ok()?)
    }

    /// A listing of the browser's windows (`list_windows`' result) with what the driver left out. It finds a window's
    /// process, its number for it and its size by the window's accessible title, which Chrome changes while a tab plays
    /// sound ("Audio playing"), shows an error page ("Network error") or after its page crashed ("Crashed"): the window is then listed with no process,
    /// another number and no size, and the tools that name a window take neither. The display says the browser's
    /// process and which toplevel shows (its `w` line), `before` the driver listed and again now: a listing made
    /// while the display said the same both times is of that toplevel. A window listed alone with the browser's
    /// process is remembered with it (or with none, in the moment before the display has mapped the browser's first
    /// toplevel, when the driver already lists its window); listed without one while that toplevel still shows, it is
    /// given back as it was listed then. With nothing remembered of the toplevel shown (the first listing came in such a state), or several
    /// windows, a window gets the browser's process alone, which the keyboard tools go by. A display that does not
    /// answer, or that changed meanwhile, leaves the listing as the driver gave it.
    pub async fn listed(&self, before: Option<Shown>, result: Value) -> Value {
        if failed(&result) {
            return result;
        }
        let windows = result.pointer("/structuredContent/windows").and_then(Value::as_array);
        let Some(windows) = windows.filter(|windows| !windows.is_empty()) else { return result };
        let Some(shown) = self.shown().await.filter(|now| before.as_ref().is_some_and(|before| before.same(now)))
        else {
            return result;
        };
        // The browser's one window: the toplevel shown alone, or, before the display has mapped it, the window the
        // driver already finds by its accessibility alone (a moment, as a session starts).
        let one = windows.len() == 1 && shown.mapped <= 1 && shown.pid > 0;
        let alone = one && shown.mapped == 1 && shown.toplevel > 0;
        let mut seen = self.seen.lock().unwrap();
        if windows.iter().all(|window| window["pid"].as_u64().is_some()) {
            if one && windows[0]["pid"].as_u64() == Some(shown.pid) {
                seen.window = Some((shown.toplevel, windows[0].clone()));
            }
            return result;
        }
        // Remembered with the toplevel that shows, or before the browser's first one was mapped: then it is that
        // browser's window all the same, and the toplevel is now known for it.
        let known = seen.window.as_mut().filter(|(toplevel, window)| {
            alone && [shown.toplevel, 0].contains(toplevel) && window["pid"].as_u64() == Some(shown.pid)
        });
        let known = known.map(|(toplevel, window)| {
            *toplevel = shown.toplevel;
            window.clone()
        });
        drop(seen);
        filled(result, &shown, known.as_ref())
    }

    /// Sends one line to the display unless a person holds control: its refusal (`err` and why) is the inner error,
    /// and control taken from the agent meanwhile blocks the call, as any call of it is then.
    async fn inject(&self, blocked: &impl Fn() -> bool, line: String) -> Result<Result<(), String>, CallError> {
        if blocked() {
            return Err(CallError::Blocked);
        }
        let answer = crate::inject::send(&self.display, line).await.map_err(CallError::Failed)?;
        match answer.strip_prefix("err").map(str::trim) {
            None if answer == "ok" => Ok(Ok(())),
            Some("control-held") => Err(CallError::Blocked),
            Some(why) => Ok(Err(why.to_owned())),
            None => Ok(Err(format!("unexpected answer {answer:?}"))),
        }
    }

    /// Learns a snapshot's element centres, the process it was read of (from the call's `arguments`, or the snapshot's
    /// own `pid` when `run_steps` reports its closing observation), and the scale of its screenshot. The driver says a
    /// window's `frame_scale` as the screenshot's pixels per window pixel, and the desktop's the other way round,
    /// output pixels per screenshot pixel. `since` diff reads compare rendered tree rows only, not element frames (a
    /// scroll shifts frames while `since_status` stays `"no_change"`), so only `elements` present in `structured` have
    /// their centres recorded.
    fn remember(&self, tool: &str, arguments: &Value, structured: Option<&Value>) {
        let Some(structured) = structured else { return };
        let pid = arguments
            .get("pid")
            .or_else(|| arguments.pointer("/target/pid"))
            .or_else(|| structured.get("pid"))
            .and_then(Value::as_u64)
            .filter(|pid| (1..=u64::from(u32::MAX)).contains(pid));
        let mut seen = self.seen.lock().unwrap();
        if let (Some(id), Some(pid)) = (structured.get("snapshot_id").and_then(Value::as_str), pid) {
            if seen.pids.len() >= MAX_SNAPSHOTS {
                seen.pids.clear();
            }
            seen.pids.insert(id.to_owned(), pid);
        }
        if let Some(scale) = structured.get("frame_scale").and_then(Value::as_f64).filter(|s| s.is_finite() && *s > 0.0)
        {
            match tool {
                "get_desktop_state" => seen.desktop_scale = Some(1.0 / scale),
                _ => seen.window_scale = Some(scale),
            }
        }
        let Some(elements) = structured.get("elements").and_then(Value::as_array) else { return };
        if seen.centres.len() + elements.len() > MAX_CENTRES {
            seen.centres.clear();
        }
        for element in elements.iter().take(MAX_CENTRES) {
            if let (Some(token), Some(centre)) = (element.get("element_token").and_then(Value::as_str), centre(element))
            {
                seen.centres.insert(token.to_owned(), centre);
            }
        }
    }

    /// Where a click the driver refused can still go (see the module's docs): an element's centre when the driver
    /// resolved the element but lacked an X11 pointer for it, or the window pixel when the driver's latest read of the
    /// window it names had no screenshot; each to the process the window is targeted by.
    fn fallback(&self, arguments: &Value, result: &Value) -> Option<Fallback> {
        if arguments.get("modifier").and_then(Value::as_array).is_some_and(|m| !m.is_empty()) {
            return None;
        }
        if let Some(token) = arguments.get("element_token").and_then(Value::as_str) {
            if !text(result).contains(NO_X11) {
                return None;
            }
            let pid = self.pid(arguments)?;
            let at = *self.seen.lock().unwrap().centres.get(token)?;
            return Some(Fallback { pid, frame: 'o', at, element: Some(token.to_owned()) });
        }
        let refusal = result.get("structuredContent")?;
        let said = |key: &str| refusal.get(key).and_then(Value::as_str);
        if said("code") != Some(NO_SCREENSHOT) || said("reason") != Some(NO_SCREENSHOT_IN_READ) {
            return None;
        }
        if desktop(arguments) || arguments.get("from_zoom").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        // The window the driver read is the one the call names.
        let named = |key: &str| arguments.get(key).or_else(|| arguments.pointer(&format!("/target/{key}")));
        let pid = refusal.get("pid").and_then(Value::as_u64)?;
        let window = refusal.get("window_id").and_then(Value::as_u64)?;
        if named("pid").and_then(Value::as_u64).is_some_and(|p| p != pid)
            || named("window_id").and_then(Value::as_u64) != Some(window)
            || !(1..=u64::from(u32::MAX)).contains(&pid)
        {
            return None;
        }
        let at = |key: &str| arguments.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
        Some(Fallback { pid, frame: 'w', at: (at("x")?, at("y")?), element: None })
    }

    /// The display's `k` or `h` line and answer for a navigation key the driver refused by whitelist alone (after it
    /// validated and focused the call's target), or for any key into the focused application that the driver refused
    /// for having no foreground target from `bring_to_front`.
    async fn navigation_fallback(&self, tool: &str, arguments: &Value, result: &Value) -> Option<(String, Value)> {
        let said = text(result);
        let focused = focused_desktop(arguments);
        let whitelist = said.starts_with(NO_INJECT_KEY) || said.starts_with(NO_INJECT_HOTKEY);
        let unverified_focus = focused && said.starts_with(NO_FOREGROUND_TARGET);
        if !whitelist && !unverified_focus {
            return None;
        }
        let (command, (tail, answered)) = key_injection(tool, arguments, focused, unverified_focus)?;
        let pid = match focused {
            true => self.shown().await.filter(|shown| shown.mapped == 1 && shown.pid > 0)?.pid,
            false => self.pid(arguments)?,
        };
        Some((format!("{command} root:{pid}{tail}"), answered))
    }

    /// Where a call that succeeded acted, in output pixels, if it acts at a place (see [`acts`]): the point the driver
    /// says it resolved, else the element's centre or the pixels the agent named (read off the scale of its latest
    /// screenshot of the window or of the desktop, whichever the pixels are of), else, for keys, the last place.
    fn acted(&self, tool: &str, arguments: &Value, result: &Value) -> Option<(f64, f64)> {
        if !acts(tool) {
            return None;
        }
        let seen = self.seen.lock().unwrap();
        let resolved = result
            .pointer("/structuredContent/screen_point")
            .and_then(Value::as_array)
            .and_then(|point| Some((point.first()?.as_f64()?, point.get(1)?.as_f64()?)));
        let element = arguments.get("element_token").and_then(Value::as_str).and_then(|t| seen.centres.get(t).copied());
        let named = || {
            let scale = if desktop(arguments) { seen.desktop_scale } else { seen.window_scale }.unwrap_or(1.0);
            Some((arguments.get("x")?.as_f64()? / scale, arguments.get("y")?.as_f64()? / scale))
        };
        let keys = !matches!(tool, "click" | "scroll");
        resolved
            .or(element)
            .or_else(named)
            .or(seen.last.filter(|_| keys))
            .filter(|(x, y)| x.is_finite() && y.is_finite())
    }
}

/// A click or scroll the display makes in place of the driver: on the process `pid`'s window, at `at` in the `frame`
/// the display's `c` and `s` lines name (`w` the window's pixels, `o` the output's), of the element `element`, if it
/// names one.
struct Fallback {
    pid: u64,
    frame: char,
    at: (f64, f64),
    element: Option<String>,
}

/// The tools that act at a place: a click, a scroll, and keys into a focused element (at its point or element when
/// named).
pub fn acts(tool: &str) -> bool {
    matches!(tool, "click" | "scroll" | "type_text" | "press_key" | "hotkey")
}

/// The tools whose arguments the admin needs beside their answer: those that act at a place, and the window reads it
/// learns snapshots from.
pub fn needs_arguments(tool: &str) -> bool {
    acts(tool) || tool == "get_window_state"
}

/// Whether the call names desktop pixels or the focused application rather than a window.
/// Every form the driver takes it in: `scope` (with a window too, it means desktop pixels sent to that window),
/// `coordinate_frame`, and a `target` of kind `desktop`.
fn desktop(arguments: &Value) -> bool {
    let is = |at: &str| arguments.pointer(at).and_then(Value::as_str) == Some("desktop");
    is("/scope") || is("/coordinate_frame") || is("/target/kind")
}

/// Whether the call goes to the focused application rather than a window: a desktop call that names no process either
/// way it can (`target` of kind `window` names a window even beside `coordinate_frame` `desktop`).
fn focused_desktop(arguments: &Value) -> bool {
    let names_process = arguments.get("pid").is_some() || arguments.pointer("/target/pid").is_some();
    let window_target = arguments.pointer("/target/kind").and_then(Value::as_str) == Some("window");
    desktop(arguments) && !names_process && !window_target
}

/// Whether the driver's injection client refuses `text` for its characters alone: one outside printable ASCII, tab and
/// newline, and no control character (which the display types for nobody: the driver's refusal says so).
/// The closing tags of agents' tool-call formats that the driver drops from the end of a text to type (its
/// `text_sanitize`, Cua Driver 0.73.4): an agent sometimes leaks them past its call's parameter.
const PROTOCOL_TAGS: &[&str] = &[
    "text",
    "parameter",
    "invoke",
    "function_calls",
    "function_call",
    "tool_use",
    "tool_call",
    "antml:parameter",
    "antml:invoke",
    "antml:function_calls",
];

/// `text` without the trailing run of [`PROTOCOL_TAGS`] closing tags (and the space between and before them) that no
/// opening tag of the same name earlier in it balances, as the driver types it; `text` itself when it ends otherwise.
/// Each name's openers are looked for once, in the whole text, so a long run of tags costs no more than its length.
fn without_protocol_tags(text: &str) -> &str {
    if !text.trim_end().ends_with('>') {
        return text;
    }
    // ASCII lowercase keeps every byte where it was.
    let lower = text.to_ascii_lowercase();
    // Where each name's first opening tag starts, as one that a `>` or a space follows.
    let first_opener = |needle: &str| {
        lower.match_indices(needle).map(|(at, _)| at).find(|at| {
            // A byte as the driver reads it: as the character of that number (a vertical tab, U+0085 and U+00A0
            // included), the way its own check does.
            lower
                .as_bytes()
                .get(at + needle.len())
                .is_some_and(|next| *next == b'>' || char::from(*next).is_whitespace())
        })
    };
    let mut firsts: Vec<(String, Option<usize>)> = Vec::new();
    let mut kept = text.trim_end();
    let mut stripped = false;
    while let Some(head) = kept.strip_suffix('>') {
        let Some(open) = head.rfind("</") else { break };
        let name = &head[open + 2..];
        if name.is_empty() || name.chars().any(char::is_whitespace) {
            break;
        }
        if !PROTOCOL_TAGS.iter().any(|tag| name.eq_ignore_ascii_case(tag)) {
            break;
        }
        let needle = format!("<{}", name.to_ascii_lowercase());
        let first = match firsts.iter().find(|(seen, _)| *seen == needle) {
            Some((_, first)) => *first,
            None => {
                let first = first_opener(&needle);
                firsts.push((needle.clone(), first));
                first
            }
        };
        // Balanced by an opening tag before it: one wholly before it, or one it ends right after (as the driver reads
        // what precedes it, where nothing follows that one).
        if first.is_some_and(|at| at + needle.len() <= open) || lower[..open].ends_with(&needle) {
            break;
        }
        kept = head[..open].trim_end();
        stripped = true;
    }
    if stripped { kept } else { text }
}

fn beyond_driver(text: &str) -> bool {
    let typable = |c: char| c == '\n' || c == '\t' || (c.is_ascii() && !c.is_ascii_control());
    !text.chars().all(typable) && !text.chars().any(|c| c.is_control() && c != '\n' && c != '\t')
}

/// What the display says of its browser and the window shown (its `w` line): the browser's process (0: not said), how
/// many toplevels are mapped, and the shown one's number (0: none) and size (0: not known).
#[derive(Debug, PartialEq)]
pub struct Shown {
    pid: u64,
    mapped: u64,
    toplevel: u64,
    width: u64,
    height: u64,
}

impl Shown {
    /// Whether `other` is of the same browser showing the same toplevel among as many: its size may have changed.
    fn same(&self, other: &Shown) -> bool {
        (self.pid, self.mapped, self.toplevel) == (other.pid, other.mapped, other.toplevel)
    }

    fn parse(answer: &str) -> Option<Shown> {
        let mut words = answer.split(' ');
        if words.next()? != "window" {
            return None;
        }
        let mut number = || words.next()?.parse::<u64>().ok();
        let shown =
            Shown { pid: number()?, mapped: number()?, toplevel: number()?, width: number()?, height: number()? };
        words.next().is_none().then_some(shown)
    }
}

/// The browser's process, when the driver placed none of the windows of `result` (a listing of every window): none has
/// its process. It finds a window's process, number and size by the window's accessible title (see
/// [`Assist::listed`]), which Chrome also changes while its tab shows an error page ("Network error"): a session
/// whose first listing came then got a window no tool takes. None when a window has its process, the listing failed,
/// or the display says no browser yet.
pub fn unplaced(shown: Option<&Shown>, result: &Value) -> Option<u64> {
    let windows = result.pointer("/structuredContent/windows").and_then(Value::as_array)?;
    let none = !failed(result) && !windows.is_empty() && windows.iter().all(|window| window["pid"].is_null());
    shown.map(|shown| shown.pid).filter(|&pid| none && pid > 0)
}

/// Whether `result` lists windows of the process `pid` alone, each with its size: the driver's own listing of the
/// browser's windows, which answers for one that placed none (see [`unplaced`]).
pub fn placed(result: &Value, pid: u64) -> bool {
    let windows = result.pointer("/structuredContent/windows").and_then(Value::as_array);
    let whole = |window: &Value| {
        window["pid"].as_u64() == Some(pid) && window["width"].as_u64() > Some(0) && window["height"].as_u64() > Some(0)
    };
    !failed(result) && windows.is_some_and(|windows| !windows.is_empty() && windows.iter().all(whole))
}

/// `result` (a listing) with each window the driver found no process for filled in: as `known` (that window, as it was
/// listed with one) with the size `shown` says now, or with the browser's process alone when nothing is known of it.
/// Its text lines say the same.
fn filled(mut result: Value, shown: &Shown, known: Option<&Value>) -> Value {
    let Some(windows) = result.pointer_mut("/structuredContent/windows").and_then(Value::as_array_mut) else {
        return result;
    };
    // Each line's change: what it says now, and what it says once filled.
    let mut lines = Vec::new();
    for window in windows.iter_mut().filter(|window| window["pid"].is_null()) {
        let Some(listed) = window["window_id"].as_u64() else { continue };
        let before = format!("window_id={listed} pid=? ");
        let Some(known) = known else {
            if shown.pid > 0 {
                window["pid"] = json!(shown.pid);
                lines.push((before, format!("window_id={listed} pid={} ", shown.pid), None));
            }
            continue;
        };
        let (Some(id), Some(pid)) = (known["window_id"].as_u64(), known["pid"].as_u64()) else { continue };
        let size = |now: u64, field: &str| if now > 0 { now } else { known[field].as_u64().unwrap_or(0) };
        let (x, y) = (known["x"].as_i64().unwrap_or(0), known["y"].as_i64().unwrap_or(0));
        let (width, height) = (size(shown.width, "width"), size(shown.height, "height"));
        window["window_id"] = json!(id);
        window["pid"] = json!(pid);
        for (field, value) in [("x", json!(x)), ("y", json!(y)), ("width", json!(width)), ("height", json!(height))] {
            window[field] = value.clone();
            window["bounds"][field] = value;
        }
        lines.push((before, format!("window_id={id} pid={pid} "), Some(format!(" {width}x{height}{x:+}{y:+} app="))));
    }
    let items = result.get_mut("content").and_then(Value::as_array_mut).into_iter().flatten();
    for text in items.filter_map(|item| item.get_mut("text")) {
        let Some(said) = text.as_str() else { continue };
        let line = |line: &str| {
            let Some((before, after, bounds)) = lines.iter().find(|(before, _, _)| line.contains(before.as_str()))
            else {
                return line.to_owned();
            };
            let line = line.replacen(before.as_str(), after, 1);
            bounds.as_ref().map_or(line.clone(), |bounds| line.replacen(" 0x0+0+0 app=", bounds, 1))
        };
        *text = json!(said.split('\n').map(line).collect::<Vec<_>>().join("\n"));
    }
    result
}

fn failed(result: &Value) -> bool {
    result.get("isError").and_then(Value::as_bool) == Some(true)
}

/// A result's text items, together.
fn text(result: &Value) -> String {
    let items = result.get("content").and_then(Value::as_array).map_or(&[][..], Vec::as_slice);
    items.iter().filter_map(|item| item.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n")
}

/// The centre of an element's frame.
fn centre(element: &Value) -> Option<(f64, f64)> {
    let frame = element.get("frame")?;
    let at = |key: &str| frame.get(key).and_then(Value::as_f64).filter(|v| v.is_finite());
    Some((at("x")? + at("w")? / 2.0, at("y")? + at("h")? / 2.0))
}

/// The driver's answer to a `type_text` of no text, counting `characters` instead.
fn typed(mut result: Value, characters: usize) -> Value {
    recount(&mut result, &format!("Typed {characters} character(s)"), characters);
    result
}

/// Says `typed` wherever `value` says the driver typed no character: its text items, and the structured result's
/// summary and count, whichever form the driver's projection gives them.
fn recount(value: &mut Value, typed: &str, characters: usize) {
    match value {
        Value::String(said) => *said = said.replacen("Typed 0 character(s)", typed, 1),
        Value::Array(items) => items.iter_mut().for_each(|item| recount(item, typed, characters)),
        Value::Object(map) => {
            for (key, item) in map.iter_mut() {
                match item {
                    Value::Number(_) if key == "characters" => *item = json!(characters),
                    _ => recount(item, typed, characters),
                }
            }
        }
        _ => {}
    }
}

/// What the driver answers a command its compositor refused.
fn refused(why: &str) -> Value {
    json!({
        "content": [{"type": "text", "text": format!("cua-compositor rejected the command: {why}")}],
        "isError": true,
        "structuredContent": {"code": "tool_invocation_failed"},
    })
}

/// The driver's answer to a pixel click, for one at `(x, y)` (of the element `element`, when it names one).
fn clicked(arguments: &Value, (x, y): (f64, f64), count: u32, element: Option<String>) -> Value {
    let mode = if arguments.get("delivery_mode").and_then(Value::as_str) == Some("foreground") {
        "foreground"
    } else {
        "background"
    };
    let (xi, yi) = (x as i32, y as i32);
    let what = match element {
        Some(token) => format!("element [{}]", token.rsplit(':').next().unwrap_or(&token)),
        None => format!("at ({x:.1}, {y:.1})"),
    };
    let text = format!(
        "Clicked {what} × {count} (delivery_mode={mode}, path={PATH}); not verified — confirm with a screenshot. \
         [window_point=({xi}, {yi}) screen_point=({xi}, {yi})]"
    );
    json!({
        "content": [{"type": "text", "text": text}],
        "structuredContent": {"path": PATH, "verified": false, "effect": "unverifiable", "delivery_mode": mode,
            "window_point": [xi, yi], "screen_point": [xi, yi]},
    })
}

/// A click's presses, as the display takes them (one to three).
fn count(arguments: &Value) -> u32 {
    arguments.get("count").and_then(Value::as_u64).map_or(1, |n| n.clamp(1, 3) as u32)
}

/// A click's button as an evdev code, none for one the display does not press.
fn button(arguments: &Value) -> Option<u32> {
    match arguments.get("button").and_then(Value::as_str) {
        None | Some("left") => Some(0x110),
        Some("right") => Some(0x111),
        Some("middle") => Some(0x112),
        Some(_) => None,
    }
}

/// A scroll's direction, axis (`0` vertical, `1` horizontal), wheel delta, and notch count (`1` to `50` steps, tripled
/// for `by: "page"`).
fn scroll_motion(arguments: &Value) -> Option<(&'static str, u32, &'static str, u32)> {
    let (direction, axis, value) = match arguments.get("direction")?.as_str()?.trim().to_ascii_lowercase().as_str() {
        "down" => ("down", 0, "15.0"),
        "up" => ("up", 0, "-15.0"),
        "left" => ("left", 1, "-15.0"),
        "right" => ("right", 1, "15.0"),
        _ => return None,
    };
    let steps = arguments.get("amount").and_then(Value::as_u64).map_or(3, |n| n.clamp(1, 50) as u32);
    let ticks = match arguments.get("by").and_then(Value::as_str) {
        None | Some("line") => steps,
        Some("page") => steps * 3,
        Some(_) => return None,
    };
    Some((direction, axis, value, ticks))
}

/// The driver's answer to a window scroll at `(x, y)`.
fn scrolled(arguments: &Value, (x, y): (f64, f64), direction: &str, ticks: u32) -> Value {
    let mode = if arguments.get("delivery_mode").and_then(Value::as_str) == Some("foreground") {
        "foreground"
    } else {
        "background"
    };
    let (xi, yi) = (x as i32, y as i32);
    let said = format!("Scrolled {direction} {ticks} ticks (focus-free via cua-compositor).");
    json!({
        "content": [{"type": "text", "text": said}],
        "structuredContent": {"path": PATH, "verified": false, "effect": "unverifiable", "delivery_mode": mode,
            "direction": direction, "ticks": ticks, "summary": said, "window_point": [xi, yi], "screen_point": [xi, yi]},
    })
}

/// A navigation or editing key the display presses and the pinned driver's injection whitelist omits.
fn navigation_key(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "delete" | "del" => Some("delete"),
        "insert" | "ins" => Some("insert"),
        "home" => Some("home"),
        "end" => Some("end"),
        "pageup" | "pgup" | "page_up" => Some("pageup"),
        "pagedown" | "pgdn" | "page_down" => Some("pagedown"),
        _ => None,
    }
}

/// Every named key the display's `k` and `h` lines press, in its canonical spelling.
fn display_named_key(name: &str) -> Option<String> {
    if let Some(nav) = navigation_key(name) {
        return Some(nav.to_owned());
    }
    let lower = name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "enter" | "return" => Some("enter".to_owned()),
        "tab" => Some("tab".to_owned()),
        "escape" | "esc" => Some("escape".to_owned()),
        "backspace" => Some("backspace".to_owned()),
        "space" => Some("space".to_owned()),
        "up" | "down" | "left" | "right" => Some(lower),
        f if f.starts_with('f') && f[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) => Some(f.to_owned()),
        _ => None,
    }
}

/// Resolves `name` to what the display's `k` or `h` line takes: any key of the display's when `any_display_key` is set
/// (including a printable ASCII character when `with_modifiers` holds), or a [`navigation_key`] alone otherwise.
fn resolved_key(name: &str, with_modifiers: bool, any_display_key: bool) -> Option<String> {
    if !any_display_key {
        return navigation_key(name).map(str::to_owned);
    }
    display_named_key(name).or_else(|| match name.trim().as_bytes() {
        [c] if with_modifiers && (0x21..0x7f).contains(c) => Some(char::from(c.to_ascii_lowercase()).to_string()),
        _ => None,
    })
}

/// A modifier the display's `h` line holds, in its canonical spelling.
fn modifier_name(name: &str) -> Option<&'static str> {
    match name.trim().to_ascii_lowercase().as_str() {
        "ctrl" | "control" => Some("ctrl"),
        "shift" => Some("shift"),
        "alt" | "option" => Some("alt"),
        "meta" | "super" | "win" | "cmd" => Some("meta"),
        _ => None,
    }
}

/// Parses a `press_key` or `hotkey` call into its command letter (`k` or `h`), the arguments after `root:{pid}`, and
/// the answer the agent gets.
fn key_injection(
    tool: &str,
    arguments: &Value,
    focused: bool,
    any_display_key: bool,
) -> Option<(char, (String, Value))> {
    let array_modifiers = |field: &str| -> Option<Vec<&'static str>> {
        let Some(items) = arguments.get(field) else { return Some(Vec::new()) };
        items.as_array()?.iter().map(|v| v.as_str().and_then(modifier_name)).collect()
    };
    match tool {
        "press_key" => {
            let raw = arguments.get("key")?.as_str()?;
            let mut modifiers = array_modifiers("modifiers")?;
            let key_part = match raw.rsplit_once('+') {
                Some((prefix, last)) if !last.is_empty() => {
                    for part in prefix.split('+') {
                        modifiers.push(modifier_name(part)?);
                    }
                    last
                }
                _ => raw,
            };
            let canonical = resolved_key(key_part, !modifiers.is_empty(), any_display_key)?;
            let display = key_part.trim();
            let said = match focused {
                true => format!("Pressed desktop key '{display}'."),
                false => format!("Pressed key '{display}' (focus-free via cua-compositor)."),
            };
            let (cmd, tail) = match modifiers.is_empty() {
                true => ('k', format!(" {canonical}")),
                false => ('h', format!(" {} {canonical}", modifiers.join(","))),
            };
            Some((cmd, (tail, key_answered(said, focused))))
        }
        "hotkey" => {
            let (modifiers, display, canonical) = if let Some(items) = arguments.get("keys") {
                let items = items.as_array()?;
                let (last, rest) = items.split_last()?;
                let raw_key = last.as_str()?;
                let modifiers: Vec<&'static str> =
                    rest.iter().map(|v| v.as_str().and_then(modifier_name)).collect::<Option<_>>()?;
                if modifiers.is_empty() {
                    return None;
                }
                let raw_parts: Vec<&str> = items.iter().map(|v| v.as_str()).collect::<Option<_>>()?;
                (modifiers, raw_parts.join("+"), resolved_key(raw_key, true, any_display_key)?)
            } else {
                let raw_key = arguments.get("key")?.as_str()?;
                let modifiers = array_modifiers("modifiers")?;
                if modifiers.is_empty() {
                    return None;
                }
                let raw_mods: Vec<&str> =
                    arguments.get("modifiers")?.as_array()?.iter().filter_map(Value::as_str).collect();
                (modifiers, format!("{}+{raw_key}", raw_mods.join("+")), resolved_key(raw_key, true, any_display_key)?)
            };
            let said = match focused {
                true => format!("Pressed desktop hotkey {display}."),
                false => format!("Pressed hotkey '{display}' (focus-free via cua-compositor)."),
            };
            Some(('h', (format!(" {} {canonical}", modifiers.join(",")), key_answered(said, focused))))
        }
        _ => None,
    }
}

fn key_answered(said: String, focused: bool) -> Value {
    let structured = match focused {
        true => json!({"scope": "desktop", "path": "wayland_focused", "effect": "unverifiable"}),
        false => json!({"delivery": {"mode": "unknown"}, "effect": "unverifiable", "route": "synthetic_events",
            "summary": said}),
    };
    json!({"content": [{"type": "text", "text": said}], "structuredContent": structured})
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn a_text_typed_for_the_driver_loses_an_agents_trailing_protocol_tags_as_the_driver_would() {
        let (text, invoke) = ("\x3c/text\x3e", "\x3c/invoke\x3e");
        assert_eq!(without_protocol_tags(&format!("Olá mundo\n{text}\n{invoke}\n")), "Olá mundo");
        // Balanced by an opening tag earlier in it, or not an agent's: kept as it is.
        let balanced = format!("\x3ctext\x3eolá{text}");
        assert_eq!(without_protocol_tags(&balanced), balanced);
        assert_eq!(without_protocol_tags("olá \x3c/div\x3e"), "olá \x3c/div\x3e");
        assert_eq!(without_protocol_tags("olá  "), "olá  ");
    }

    /// The driver's answer to a `type_text` it typed `n` characters of.
    /// As the pinned driver's projection gives it (measured end to end): its summary in the structured result too.
    pub(crate) fn typed_answer(n: usize) -> Value {
        let said = format!("Typed {n} character(s) (focus-free via cua-compositor).");
        json!({"content": [{"type": "text", "text": said}], "structuredContent": {"delivery": {"mode": "background"},
            "effect": "unverifiable", "route": "synthetic_events", "summary": said}})
    }

    /// An assist on a display that answers each line with `answer`, and the lines it was sent.
    fn on_display(
        name: &str,
        answer: &'static str,
    ) -> (Assist, std::sync::Arc<std::sync::Mutex<Vec<String>>>, crate::private::TestDir) {
        let dir = crate::private::test_dir(&format!("assist-{name}"));
        let lines = crate::inject::fake(dir.join("display.sock"), move |_| answer.to_owned());
        (Assist::new(dir.join("display.sock")), lines, dir)
    }

    /// The route `assist` gives a `type_text` of `text` with `arguments`, and the arguments the driver then gets.
    fn routed(assist: &Assist, mut arguments: Value) -> (Route, Value) {
        let route = assist.route("type_text", &mut arguments);
        (route, arguments)
    }

    #[tokio::test]
    async fn an_agents_trailing_protocol_tags_never_reach_the_display_unless_asked_literally() {
        let (assist, _lines, _dir) = on_display("tags", "ok");
        let tag = "\x3c/text\x3e";
        let (route, _) = routed(&assist, json!({"pid": 7, "text": format!("olá{tag}")}));
        assert_eq!(route, Route::Text { text: "olá".into(), pid: 7 });
        let (route, _) = routed(&assist, json!({"pid": 7, "text": format!("olá{tag}"), "literal": true}));
        assert_eq!(route, Route::Text { text: format!("olá{tag}"), pid: 7 });
        // Nothing left beyond the driver: it types the rest itself, dropping the tags as it does.
        assert_eq!(routed(&assist, json!({"pid": 7, "text": format!("\u{a0}{tag}")})).0, Route::Driver);
        // A carriage return the driver cannot type goes with the space the tags end.
        let (route, _) = routed(&assist, json!({"pid": 7, "text": format!("Olá\r\n{tag}\r\n")}));
        assert_eq!(route, Route::Text { text: "Olá".into(), pid: 7 });
        // A run of a megabyte of tags takes no longer than its length.
        let many = format!("olá{}", tag.repeat(150_000));
        let began = std::time::Instant::now();
        assert_eq!(without_protocol_tags(&many), "olá");
        assert!(began.elapsed() < std::time::Duration::from_secs(5), "{:?}", began.elapsed());
        // What the driver gets has them dropped too, whatever the route.
        let (route, sent) = routed(&assist, json!({"pid": 7, "text": format!("ok{tag}")}));
        assert_eq!((route, sent["text"].as_str()), (Route::Driver, Some("ok")));
        // An opener the driver sees as one (a vertical tab after its name) keeps the closing tag.
        let opened = format!("Olá\x3ctext\u{b}{tag}");
        assert_eq!(without_protocol_tags(&opened), opened);
        // Within the limit once the tags are dropped.
        let long = format!("{}{}", "é".repeat(MAX_TEXT / 2), tag.repeat(8));
        assert!(long.len() > MAX_TEXT);
        assert!(matches!(routed(&assist, json!({"pid": 7, "text": long})).0, Route::Text { .. }));
    }

    #[tokio::test]
    async fn only_text_the_driver_cannot_type_into_a_known_process_s_window_goes_to_the_display() {
        let (assist, _lines, _dir) = on_display("routes", "ok");
        let (route, sent) = routed(&assist, json!({"pid": 7, "x": 10, "y": 20, "text": "é—中"}));
        assert_eq!(route, Route::Text { text: "é—中".into(), pid: 7 });
        assert_eq!(sent["text"], "", "the driver targets the call with no text");
        // By element: the process its snapshot was read of.
        let token = json!({"element_token": "s0000002a:3", "text": "é"});
        assert_eq!(routed(&assist, token.clone()).0, Route::Driver, "no snapshot of it relayed");
        let read = json!({"content": [], "structuredContent": {"snapshot_id": "s0000002a"}});
        let window = json!({"pid": 9, "window_id": 2});
        assist.answered(|| false, "get_window_state", Some(&window), Route::Driver, read).await.unwrap();
        assert_eq!(routed(&assist, token).0, Route::Text { text: "é".into(), pid: 9 });
        // A window named through `target` beside `coordinate_frame: "desktop"` still goes to that window's process.
        let target_window = json!({"target": {"kind": "window", "pid": 7, "window_id": 2},
            "coordinate_frame": "desktop", "x": 10, "y": 20, "text": "é"});
        assert_eq!(routed(&assist, target_window).0, Route::Text { text: "é".into(), pid: 7 });
        let paused_target = json!({"target": {"kind": "window", "pid": 7, "window_id": 2},
            "coordinate_frame": "desktop", "delay_ms": 50, "text": "a"});
        assert_eq!(routed(&assist, paused_target).0, Route::NoPause);
        for (tool, mut call) in [
            ("type_text", json!({"pid": 7, "text": "plain ascii\twith\ttabs\n"})),
            // Into the focused application the driver types any text itself.
            ("type_text", json!({"scope": "desktop", "text": "é"})),
            // A control character: the driver says why it cannot type it.
            ("type_text", json!({"pid": 7, "text": "é\u{7}"})),
            // No process the text could be held to.
            ("type_text", json!({"window_id": 2, "text": "é"})),
            ("press_key", json!({"pid": 7, "key": "é"})),
        ] {
            let before = call.clone();
            assert_eq!(assist.route(tool, &mut call), Route::Driver, "{before}");
            assert_eq!(call, before);
        }
    }

    /// The driver's listing of one window: with its process, number and size, or (`found` false) as it lists a window
    /// whose accessible title it could not match.
    pub(crate) fn listing(found: bool) -> Value {
        let (id, pid, width, height) =
            if found { (2031616_u64, json!(31), 1280, 800) } else { (4278190080, Value::Null, 0, 0) };
        let said = format!(
            "Found 1 windows:\n  window_id={id} pid={} \"Page - Google Chrome [google-chrome]\" {width}x{height}+0+0 app=google-chrome",
            pid.as_u64().map_or("?".to_owned(), |pid| pid.to_string())
        );
        json!({"content": [{"type": "text", "text": said}], "structuredContent": {"windows": [{
            "app_name": "google-chrome", "bounds": {"height": height, "width": width, "x": 0, "y": 0}, "height": height,
            "is_on_screen": true, "pid": pid, "title": "Page - Google Chrome [google-chrome]", "width": width,
            "window_id": id, "x": 0, "y": 0, "z_index": null}]}})
    }

    /// An assist on a display whose answer to `w` is what the cell returned holds.
    fn on_windows(name: &str) -> (Assist, std::sync::Arc<std::sync::Mutex<String>>, crate::private::TestDir) {
        let dir = crate::private::test_dir(&format!("assist-{name}"));
        let answer = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
        let said = answer.clone();
        crate::inject::fake(dir.join("display.sock"), move |_| said.lock().unwrap().clone());
        (Assist::new(dir.join("display.sock")), answer, dir)
    }

    async fn list(assist: &Assist, result: Value) -> Value {
        assist.listed(assist.shown().await, result).await
    }

    #[tokio::test]
    async fn a_window_listed_without_its_process_is_given_back_as_it_was_listed_with_one() {
        let (assist, answer, _dir) = on_windows("listed");
        *answer.lock().unwrap() = "window 31 1 1 1280 800".to_owned();
        assert_eq!(list(&assist, listing(true)).await, listing(true), "a whole listing stays as it is");
        // The tab plays sound, or its page crashed: the same toplevel shows, now at another size.
        *answer.lock().unwrap() = "window 31 1 1 1600 900".to_owned();
        let given = list(&assist, listing(false)).await;
        let window = &given["structuredContent"]["windows"][0];
        assert_eq!((&window["pid"], &window["window_id"]), (&json!(31), &json!(2031616)));
        assert_eq!(window["bounds"], json!({"height": 900, "width": 1600, "x": 0, "y": 0}));
        assert_eq!((&window["width"], &window["height"]), (&json!(1600), &json!(900)));
        assert_eq!(
            given["content"][0]["text"],
            "Found 1 windows:\n  window_id=2031616 pid=31 \"Page - Google Chrome [google-chrome]\" 1600x900+0+0 app=google-chrome"
        );
        // A size the display does not know leaves the one listed before.
        *answer.lock().unwrap() = "window 31 1 1 0 0".to_owned();
        assert_eq!(list(&assist, listing(false)).await, listing(true));
    }

    #[tokio::test]
    async fn a_window_listed_before_the_display_mapped_it_is_remembered_for_the_toplevel_that_shows_next() {
        let (assist, answer, _dir) = on_windows("unmapped");
        // As a session starts: the driver finds the window by its accessibility, the display has mapped none yet.
        *answer.lock().unwrap() = "window 31 0 0 0 0".to_owned();
        assert_eq!(list(&assist, listing(true)).await, listing(true));
        // Then its toplevel shows, and the tab plays sound: it is that window.
        *answer.lock().unwrap() = "window 31 1 1 1280 800".to_owned();
        assert_eq!(list(&assist, listing(false)).await, listing(true));
        // Known for that toplevel from then on: another one is not it.
        *answer.lock().unwrap() = "window 31 1 2 1280 800".to_owned();
        let given = list(&assist, listing(false)).await;
        assert_eq!(given["structuredContent"]["windows"][0]["window_id"], 4278190080_u64);
        // Another browser's (it opened again) never is.
        *answer.lock().unwrap() = "window 31 0 0 0 0".to_owned();
        assert_eq!(list(&assist, listing(true)).await, listing(true));
        *answer.lock().unwrap() = "window 77 1 1 1280 800".to_owned();
        let given = list(&assist, listing(false)).await;
        assert_eq!(given["structuredContent"]["windows"][0]["window_id"], 4278190080_u64);
    }

    #[tokio::test]
    async fn a_window_nothing_is_known_of_gets_the_browsers_process_alone() {
        let (assist, answer, _dir) = on_windows("unknown");
        let with_process = |pid: u64| {
            let mut listing = listing(false);
            listing["structuredContent"]["windows"][0]["pid"] = json!(pid);
            let said = listing["content"][0]["text"].as_str().unwrap().replace("pid=?", &format!("pid={pid}"));
            listing["content"][0]["text"] = json!(said);
            listing
        };
        // The first listing came with the tab already in such a state.
        *answer.lock().unwrap() = "window 31 1 1 1280 800".to_owned();
        assert_eq!(list(&assist, listing(false)).await, with_process(31));
        // Another toplevel shows than the one remembered (the browser opened again), or another browser runs.
        assert_eq!(list(&assist, listing(true)).await, listing(true));
        *answer.lock().unwrap() = "window 31 1 2 1280 800".to_owned();
        assert_eq!(list(&assist, listing(false)).await, with_process(31));
        *answer.lock().unwrap() = "window 77 1 1 1280 800".to_owned();
        assert_eq!(list(&assist, listing(false)).await, with_process(77));
        // Several windows: each without a process gets the browser's, and nothing else of it changes.
        *answer.lock().unwrap() = "window 31 2 1 1280 800".to_owned();
        let mut two = listing(false);
        let (first, mut second) = (listing(true), listing(false));
        second["structuredContent"]["windows"][0]["window_id"] = json!(4278190081_u64);
        let windows =
            vec![first["structuredContent"]["windows"][0].clone(), second["structuredContent"]["windows"][0].clone()];
        two["structuredContent"]["windows"] = json!(windows);
        two["content"][0]["text"] = json!(
            "Found 2 windows:\n  window_id=2031616 pid=31 \"A\" 1280x800+0+0 app=google-chrome\n  window_id=4278190081 pid=? \"B\" 0x0+0+0 app=google-chrome"
        );
        let given = list(&assist, two).await;
        assert_eq!(given["structuredContent"]["windows"][1]["pid"], 31);
        assert_eq!(given["structuredContent"]["windows"][1]["window_id"], 4278190081_u64);
        assert_eq!(given["structuredContent"]["windows"][1]["bounds"]["width"], 0);
        assert_eq!(
            given["content"][0]["text"],
            "Found 2 windows:\n  window_id=2031616 pid=31 \"A\" 1280x800+0+0 app=google-chrome\n  window_id=4278190081 pid=31 \"B\" 0x0+0+0 app=google-chrome"
        );
    }

    #[tokio::test]
    async fn a_listing_made_while_the_window_shown_changed_is_neither_remembered_nor_filled() {
        let (assist, answer, _dir) = on_windows("changed");
        // The driver listed the first window, and the browser showed another before the display was asked again.
        *answer.lock().unwrap() = "window 31 1 1 1280 800".to_owned();
        let before = assist.shown().await;
        *answer.lock().unwrap() = "window 31 1 2 1280 800".to_owned();
        assert_eq!(assist.listed(before, listing(true)).await, listing(true));
        // The first window's number was not taken for the second's: listed without its process, the second gets the
        // browser's alone.
        let given = list(&assist, listing(false)).await;
        assert_eq!(given["structuredContent"]["windows"][0]["pid"], 31);
        assert_eq!(given["structuredContent"]["windows"][0]["window_id"], 4278190080_u64);
        // Nor is a listing filled across such a change, or one the driver refused.
        let before = assist.shown().await;
        *answer.lock().unwrap() = "window 31 1 3 1280 800".to_owned();
        assert_eq!(assist.listed(before, listing(false)).await, listing(false));
        let refusal = refused("no");
        assert_eq!(list(&assist, refusal.clone()).await, refusal);
        // A window the driver gave another process than the display's browser is not remembered either.
        *answer.lock().unwrap() = "window 77 1 3 1280 800".to_owned();
        assert_eq!(list(&assist, listing(true)).await, listing(true));
        let given = list(&assist, listing(false)).await;
        assert_eq!(given["structuredContent"]["windows"][0]["window_id"], 4278190080_u64);
    }

    #[test]
    fn a_listing_that_places_no_window_is_asked_again_of_the_browsers_process() {
        let shown = Shown::parse("window 31 1 1 1280 800");
        // The driver placed none: the browser's process is whose windows to ask it for.
        assert_eq!(unplaced(shown.as_ref(), &listing(false)), Some(31));
        // Not when it placed its window, when it refused, or before the display knows a browser.
        assert_eq!(unplaced(shown.as_ref(), &listing(true)), None);
        assert_eq!(unplaced(shown.as_ref(), &refused("no")), None);
        assert_eq!(unplaced(None, &listing(false)), None);
        assert_eq!(unplaced(Shown::parse("window 0 1 1 1280 800").as_ref(), &listing(false)), None);
        // What it then lists answers only as that process's windows, each with its size.
        assert!(placed(&listing(true), 31));
        assert!(!placed(&listing(true), 77) && !placed(&listing(false), 31) && !placed(&refused("no"), 31));
    }

    #[tokio::test]
    async fn a_display_that_says_nothing_of_its_window_leaves_the_listing_as_the_driver_gave_it() {
        let (assist, answer, _dir) = on_windows("silent");
        for said in ["err unknown-command", "window 0 1 1 1280 800", "window 31 1", "window 31 1 1 1280 800 9", "ok"] {
            *answer.lock().unwrap() = said.to_owned();
            assert_eq!(list(&assist, listing(false)).await, listing(false), "{said}");
        }
        // No display at all.
        let gone = Assist::new(std::path::PathBuf::from("/nonexistent/display.sock"));
        assert_eq!(list(&gone, listing(false)).await, listing(false));
        assert_eq!(
            Shown::parse("window 31 1 4 1280 800"),
            Some(Shown { pid: 31, mapped: 1, toplevel: 4, width: 1280, height: 800 })
        );
    }

    #[tokio::test]
    async fn typed_text_is_answered_as_the_driver_answers_text_and_only_while_the_agent_may_act() {
        let (assist, lines, _dir) = on_display("typed", "ok");
        let call = json!({"pid": 7, "x": 10, "y": 20, "text": "é—中"});
        let answer = assist.answered(
            || false,
            "type_text",
            Some(&call),
            Route::Text { text: "é—中".into(), pid: 7 },
            typed_answer(0),
        );
        assert_eq!(answer.await.unwrap(), typed_answer(3), "exactly the driver's answer for three characters");
        assert_eq!(*lines.lock().unwrap(), ["u root:7 c3a9e28094e4b8ad"], "into the process the driver targets");
        // A person holds control: the display is sent nothing, and the call is blocked as every call then is.
        let blocked = assist.answered(
            || true,
            "type_text",
            Some(&call),
            Route::Text { text: "é".into(), pid: 7 },
            typed_answer(0),
        );
        assert!(matches!(blocked.await, Err(CallError::Blocked)));
        assert_eq!(lines.lock().unwrap().len(), 1);
        // A driver that refused the target: its answer as it is, and nothing typed.
        let refusal = json!({"content": [{"type": "text", "text": "stale"}], "isError": true});
        let answer = assist.answered(
            || false,
            "type_text",
            Some(&call),
            Route::Text { text: "é".into(), pid: 7 },
            refusal.clone(),
        );
        assert_eq!(answer.await.unwrap(), refusal);
        assert_eq!(lines.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn a_pause_between_characters_is_refused_into_a_window_and_left_to_the_driver_into_the_focused_application() {
        let (assist, lines, _dir) = on_display("pause", "ok");
        for call in [
            json!({"pid": 7, "text": "ab", "delay_ms": 150}),
            json!({"window_id": 2, "text": "é", "delay_ms": 1}),
            json!({"element_token": "s0000002a:3", "text": "ab", "delay_ms": 150}),
            // A window named the other way, in the desktop's coordinates.
            json!({"target": {"kind": "window", "pid": 7, "window_id": 2}, "coordinate_frame": "desktop",
                "text": "ab", "delay_ms": 150}),
        ] {
            let (route, sent) = routed(&assist, call.clone());
            assert_eq!(route, Route::NoPause, "{call}");
            assert_eq!(sent, call, "nothing of it changed");
            let refusal = route.refusal().expect("answered without the driver");
            assert_eq!(
                (&refusal["isError"], &refusal["structuredContent"]["code"]),
                (&json!(true), &json!("delay_unsupported"))
            );
        }
        // No pause asked, or the focused application, where the driver keeps it.
        for mut call in [
            json!({"pid": 7, "text": "ab", "delay_ms": 0}),
            json!({"scope": "desktop", "text": "ab", "delay_ms": 150}),
            json!({"target": {"kind": "desktop"}, "text": "ab", "delay_ms": 150}),
        ] {
            let before = call.clone();
            assert_eq!(assist.route("type_text", &mut call), Route::Driver, "{before}");
        }
        assert!(lines.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn control_taken_while_the_display_types_blocks_the_call() {
        let (assist, _lines, _dir) = on_display("held", "err control-held");
        let answer =
            assist.answered(|| false, "type_text", None, Route::Text { text: "é".into(), pid: 7 }, typed_answer(0));
        assert!(matches!(answer.await, Err(CallError::Blocked)));
        let (assist, _lines, _dir) = on_display("long", "err text-too-long");
        let answer = assist
            .answered(|| false, "type_text", None, Route::Text { text: "é".into(), pid: 7 }, typed_answer(0))
            .await;
        assert_eq!(answer.unwrap()["content"][0]["text"], "cua-compositor rejected the command: text-too-long");
    }

    /// A snapshot of two elements in the elements format, at a screenshot of `scale`.
    fn snapshot(scale: f64) -> Value {
        json!({"content": [{"type": "text", "text": "tree"}], "structuredContent": {"frame_scale": scale,
            "snapshot_id": "s0000002a", "elements": [
            {"element_index": 3, "element_token": "s0000002a:3", "role": "menu item", "label": "Mute",
                "actions": ["select", "showContextMenu"], "frame": {"x": 100, "y": 200, "w": 80, "h": 30}},
            {"element_index": 4, "element_token": "s0000002a:4", "role": "push button", "label": "Post"},
        ]}})
    }

    #[tokio::test]
    async fn the_agent_acts_where_its_element_its_point_or_its_last_place_is_and_the_agent_hears_nothing_of_it() {
        let (assist, _lines, _dir) = on_display("places", "ok");
        let mut places = assist.places();
        let read = assist.answered(|| false, "get_window_state", None, Route::Driver, snapshot(0.5)).await.unwrap();
        assert_eq!(read, snapshot(0.5), "the snapshot goes on as it is");
        let clicked = json!({"content": [{"type": "text", "text": "Clicked element [3] (pid 7)."}],
            "structuredContent": {"path": "ax", "verified": false, "effect": "unverifiable"}});
        let call = json!({"element_token": "s0000002a:3"});
        let answer = assist.answered(|| false, "click", Some(&call), Route::Driver, clicked.clone()).await;
        assert_eq!(answer.unwrap(), clicked, "the agent's answer is the driver's");
        assert_eq!(*places.borrow_and_update(), Some((140, 215)), "the centre of the element's frame");
        // Keys into the focused element: where the agent last acted.
        let pressed = json!({"content": [{"type": "text", "text": "Pressed enter."}]});
        assist.answered(|| false, "press_key", Some(&json!({"key": "enter"})), Route::Driver, pressed).await.unwrap();
        assert!(places.has_changed().unwrap());
        assert_eq!(*places.borrow_and_update(), Some((140, 215)));
        // Pixels read off the half-size screenshot, unless the driver says where they landed.
        let pixel = json!({"content": [{"type": "text", "text": "Clicked at (10.0, 20.0)"}]});
        let call = json!({"pid": 7, "window_id": 2, "x": 10, "y": 20});
        assist.answered(|| false, "hotkey", Some(&call), Route::Driver, pixel.clone()).await.unwrap();
        assert_eq!(*places.borrow_and_update(), Some((20, 40)));
        let resolved = json!({"content": [], "structuredContent": {"screen_point": [33, 44]}});
        assist.answered(|| false, "click", Some(&call), Route::Driver, resolved).await.unwrap();
        assert_eq!(*places.borrow_and_update(), Some((33, 44)));
        // An element of no known frame, or a failed call, acts nowhere.
        let call = json!({"element_token": "s0000002a:4"});
        assist.answered(|| false, "click", Some(&call), Route::Driver, clicked).await.unwrap();
        let failed = json!({"content": [], "isError": true});
        assist.answered(|| false, "press_key", Some(&json!({})), Route::Driver, failed).await.unwrap();
        assert!(!places.has_changed().unwrap());
    }

    #[tokio::test]
    async fn pixels_are_read_off_the_scale_of_the_screenshot_they_are_of_window_or_desktop() {
        let (assist, _lines, _dir) = on_display("scales", "ok");
        let mut places = assist.places();
        // A window downsized to half (its screenshot's pixels per window pixel), and a desktop to a quarter (the
        // driver says output pixels per screenshot pixel there).
        let window = json!({"content": [], "structuredContent": {"frame_scale": 0.5}});
        assist.answered(|| false, "get_window_state", Some(&json!({"pid": 7})), Route::Driver, window).await.unwrap();
        let desktop = json!({"content": [], "structuredContent": {"frame_scale": 4.0}});
        assist.answered(|| false, "get_desktop_state", Some(&json!({})), Route::Driver, desktop).await.unwrap();
        let pressed = json!({"content": [{"type": "text", "text": "Pressed."}]});
        let at = |call: Value| {
            let (assist, pressed) = (&assist, pressed.clone());
            async move { assist.answered(|| false, "hotkey", Some(&call), Route::Driver, pressed).await.unwrap() }
        };
        at(json!({"pid": 7, "window_id": 2, "x": 100, "y": 50, "keys": ["ctrl", "v"]})).await;
        assert_eq!(*places.borrow_and_update(), Some((200, 100)), "window pixels at half size");
        at(json!({"scope": "desktop", "x": 100, "y": 50, "keys": ["ctrl", "v"]})).await;
        assert_eq!(*places.borrow_and_update(), Some((400, 200)), "desktop pixels at a quarter");
        // Every form the driver takes desktop pixels in, and a window target's pixels.
        for (call, place) in [
            (json!({"coordinate_frame": "desktop", "pid": 7, "x": 10, "y": 10}), (40, 40)),
            (json!({"scope": "desktop", "pid": 7, "window_id": 2, "x": 10, "y": 10}), (40, 40)),
            (json!({"target": {"kind": "desktop", "display_id": "primary"}, "x": 10, "y": 10}), (40, 40)),
            (json!({"target": {"kind": "window", "pid": 7, "window_id": 2}, "x": 10, "y": 10}), (20, 20)),
            (json!({"scope": "window", "pid": 7, "window_id": 2, "x": 10, "y": 10}), (20, 20)),
        ] {
            at(call.clone()).await;
            assert_eq!(*places.borrow_and_update(), Some(place), "{call}");
        }
    }

    #[tokio::test]
    async fn a_click_the_driver_cannot_deliver_here_is_the_display_s_at_the_element_or_the_window_pixel() {
        let (assist, lines, _dir) = on_display("fallback", "ok");
        let call = json!({"element_token": "s0000002a:3"});
        let no_x11 = json!({"content": [{"type": "text", "text": "cannot inject input: X11 connection failed"}],
            "isError": true});
        let answer = assist.answered(|| false, "click", Some(&call), Route::Driver, no_x11.clone()).await;
        assert_eq!(answer.unwrap(), no_x11, "no snapshot of it relayed, so neither its frame nor its process");
        let window = json!({"pid": 7, "window_id": 2});
        assist.answered(|| false, "get_window_state", Some(&window), Route::Driver, snapshot(1.0)).await.unwrap();
        let no_x11 = json!({"content": [{"type": "text", "text":
            "AT-SPI element click failed: cannot inject input: X11 connection failed (DISPLAY=None): no display"}],
            "isError": true, "structuredContent": {"code": "tool_invocation_failed"}});
        let call = json!({"element_token": "s0000002a:3", "delivery_mode": "foreground"});
        let answer = assist.answered(|| false, "click", Some(&call), Route::Driver, no_x11.clone()).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");
        assert_eq!(answer["structuredContent"]["path"], PATH);
        assert_eq!(answer["structuredContent"]["delivery_mode"], "foreground");
        assert!(answer["content"][0]["text"].as_str().unwrap().starts_with("Clicked element [3] × 1"), "{answer}");
        let no_shot = json!({"content": [{"type": "text", "text": "No screenshot frame for window 2"}], "isError": true,
            "structuredContent": {"code": NO_SCREENSHOT, "reason": "no_screenshot", "pid": 7, "window_id": 2}});
        let call = json!({"pid": 7, "window_id": 2, "x": 10.5, "y": 20, "count": 2, "button": "right"});
        let answer = assist.answered(|| false, "click", Some(&call), Route::Driver, no_shot.clone()).await.unwrap();
        assert_eq!(answer["structuredContent"]["screen_point"], json!([10, 20]));
        assert_eq!(
            *lines.lock().unwrap(),
            ["c root:7 o 140 215 1 272", "c root:7 w 10.5 20 2 273"],
            "on the process alone"
        );
        // A window the driver never read, read by another session, or another than the one named keeps its refusal.
        for (reason, window) in [("window_never_read", 2), ("other_session", 2), ("no_screenshot", 3)] {
            let refusal = json!({"content": [], "isError": true,
                "structuredContent": {"code": NO_SCREENSHOT, "reason": reason, "pid": 7, "window_id": window}});
            let answer = assist.answered(|| false, "click", Some(&call), Route::Driver, refusal.clone()).await;
            assert_eq!(answer.unwrap(), refusal, "{reason} {window}");
        }
        // An element of no known frame, a modified click, desktop pixels, and a person in control are left as the
        // driver answered, or blocked.
        let unknown = json!({"element_token": "s0000002a:9"});
        assert_eq!(
            assist.answered(|| false, "click", Some(&unknown), Route::Driver, no_x11.clone()).await.unwrap(),
            no_x11
        );
        let modified = json!({"element_token": "s0000002a:3", "modifier": ["ctrl"]});
        assert_eq!(
            assist.answered(|| false, "click", Some(&modified), Route::Driver, no_x11.clone()).await.unwrap(),
            no_x11
        );
        let desktop = json!({"scope": "desktop", "x": 1, "y": 2});
        assert_eq!(
            assist.answered(|| false, "click", Some(&desktop), Route::Driver, no_shot.clone()).await.unwrap(),
            no_shot
        );
        let call = json!({"element_token": "s0000002a:3"});
        assert!(matches!(
            assist.answered(|| true, "click", Some(&call), Route::Driver, no_x11).await,
            Err(CallError::Blocked)
        ));
        assert_eq!(lines.lock().unwrap().len(), 2);
        // The display refuses a click whose target is not the window shown, or what is under the point another's.
        let (assist, _lines, _dir) = on_display("elsewhere", "err other-surface-at-point");
        let answer = assist
            .answered(
                || false,
                "click",
                Some(&json!({"pid": 7, "window_id": 2, "x": 1, "y": 1})),
                Route::Driver,
                no_shot.clone(),
            )
            .await
            .unwrap();
        assert_eq!(answer["isError"], true);
        assert_eq!(answer["content"][0]["text"], "cua-compositor rejected the command: other-surface-at-point");
    }

    #[tokio::test]
    async fn navigation_keys_the_driver_refuses_by_whitelist_go_to_the_display() {
        let dir = crate::private::test_dir("assist-nav-keys");
        let lines = crate::inject::fake(dir.join("display.sock"), |line| {
            if line == "w" { "window 7 1 3 1280 800".to_owned() } else { "ok".to_owned() }
        });
        let assist = Assist::new(dir.join("display.sock"));
        let window = json!({"pid": 7, "window_id": 2});
        assist.answered(|| false, "get_window_state", Some(&window), Route::Driver, snapshot(1.0)).await.unwrap();

        let no_key = |k: &str| {
            json!({"content": [{"type": "text", "text":
                format!("{NO_INJECT_KEY}{k:?}; supported keys: enter, return, tab")}],
                "isError": true, "structuredContent": {"code": "tool_invocation_failed"}})
        };
        let no_hotkey = |k: &str| {
            json!({"content": [{"type": "text", "text": format!("{NO_INJECT_HOTKEY}{k:?}")}],
                "isError": true, "structuredContent": {"code": "tool_invocation_failed"}})
        };

        // Window-targeted press_key: by pid, by element_token, with modifiers, and as a key+modifier string.
        let answer = assist
            .answered(|| false, "press_key", Some(&json!({"pid": 7, "key": "pageup"})), Route::Driver, no_key("pageup"))
            .await
            .unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");
        assert_eq!(answer["content"][0]["text"], "Pressed key 'pageup' (focus-free via cua-compositor).");

        let call = json!({"element_token": "s0000002a:3", "key": "Page_Down", "modifiers": ["Shift"]});
        let answer =
            assist.answered(|| false, "press_key", Some(&call), Route::Driver, no_hotkey("page_down")).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");

        let call = json!({"pid": 7, "key": "ctrl+End"});
        let answer =
            assist.answered(|| false, "press_key", Some(&call), Route::Driver, no_hotkey("end")).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");

        // Window-targeted hotkey, and desktop-scope press_key once the driver verified focus.
        let call = json!({"pid": 7, "keys": ["Control", "Home"]});
        let answer = assist.answered(|| false, "hotkey", Some(&call), Route::Driver, no_hotkey("home")).await.unwrap();
        assert_eq!(answer["content"][0]["text"], "Pressed hotkey 'Control+Home' (focus-free via cua-compositor).");

        let call = json!({"scope": "desktop", "key": "delete"});
        let answer =
            assist.answered(|| false, "press_key", Some(&call), Route::Driver, no_key("delete")).await.unwrap();
        assert_eq!(answer["content"][0]["text"], "Pressed desktop key 'delete'.");

        assert_eq!(
            *lines.lock().unwrap(),
            [
                "k root:7 pageup",
                "h root:7 shift pagedown",
                "h root:7 ctrl end",
                "h root:7 ctrl home",
                "w",
                "k root:7 delete",
            ]
        );

        // Keys outside the navigation set, other refusals, and a person holding control stay refused or blocked.
        for (tool, call, refusal) in [
            ("press_key", json!({"pid": 7, "key": "f13"}), no_key("f13")),
            ("press_key", json!({"pid": 7, "key": "a"}), no_key("a")),
            ("hotkey", json!({"pid": 7, "keys": ["home"]}), no_hotkey("home")),
            (
                "press_key",
                json!({"scope": "desktop", "key": "pageup"}),
                json!({"content": [{"type": "text", "text": "foreground_unavailable"}], "isError": true}),
            ),
        ] {
            let got = assist.answered(|| false, tool, Some(&call), Route::Driver, refusal.clone()).await.unwrap();
            assert_eq!(got, refusal, "{tool} {call}");
        }
        assert!(matches!(
            assist
                .answered(|| true, "press_key", Some(&json!({"pid": 7, "key": "home"})), Route::Driver, no_key("home"))
                .await,
            Err(CallError::Blocked)
        ));
    }

    #[tokio::test]
    async fn desktop_keys_the_driver_refuses_without_bring_to_front_go_to_the_browser_shown_alone() {
        let dir = crate::private::test_dir("assist-desktop-keys");
        let answer = std::sync::Arc::new(std::sync::Mutex::new("window 7 1 3 1280 800".to_owned()));
        let shown = answer.clone();
        let lines = crate::inject::fake(dir.join("display.sock"), move |line| {
            if line == "w" { shown.lock().unwrap().clone() } else { "ok".to_owned() }
        });
        let assist = Assist::new(dir.join("display.sock"));
        let no_foreground = json!({
            "content": [{"type": "text", "text":
                format!("{NO_FOREGROUND_TARGET}; call bring_to_front before desktop keyboard input")}],
            "isError": true,
            "structuredContent": {"code": "tool_invocation_failed"},
        });

        let pressed = assist
            .answered(
                || false,
                "press_key",
                Some(&json!({"scope": "desktop", "key": "Return"})),
                Route::Driver,
                no_foreground.clone(),
            )
            .await
            .unwrap();
        assert_eq!(pressed["isError"], Value::Null, "{pressed}");
        assert_eq!(pressed["content"][0]["text"], "Pressed desktop key 'Return'.");
        assert_eq!(pressed["structuredContent"]["path"], "wayland_focused");

        let chord = assist
            .answered(
                || false,
                "hotkey",
                Some(&json!({"target": {"kind": "desktop", "display_id": "primary"}, "keys": ["ctrl", "L"]})),
                Route::Driver,
                no_foreground.clone(),
            )
            .await
            .unwrap();
        assert_eq!(chord["content"][0]["text"], "Pressed desktop hotkey ctrl+L.");

        let nav = assist
            .answered(
                || false,
                "press_key",
                Some(&json!({"scope": "desktop", "key": "ctrl+Page_Down"})),
                Route::Driver,
                no_foreground.clone(),
            )
            .await
            .unwrap();
        assert_eq!(nav["content"][0]["text"], "Pressed desktop key 'Page_Down'.");

        // A window named in `target` beside `coordinate_frame: "desktop"` uses `/target/pid` without asking `w`.
        let no_key = json!({"content": [{"type": "text", "text": format!("{NO_INJECT_KEY}\"end\"")}], "isError": true});
        let window_target = json!({"target": {"kind": "window", "pid": 9, "window_id": 2}, "coordinate_frame": "desktop", "key": "End"});
        let targeted =
            assist.answered(|| false, "press_key", Some(&window_target), Route::Driver, no_key).await.unwrap();
        assert_eq!(targeted["content"][0]["text"], "Pressed key 'End' (focus-free via cua-compositor).");

        assert_eq!(
            *lines.lock().unwrap(),
            ["w", "k root:7 enter", "w", "h root:7 ctrl l", "w", "h root:7 ctrl pagedown", "k root:9 end",]
        );

        // Unsupported keys, single characters without modifiers, and ambiguous multi-window state stay refused.
        for (tool, call) in [
            ("press_key", json!({"scope": "desktop", "key": "f13"})),
            ("press_key", json!({"scope": "desktop", "key": "a"})),
            ("hotkey", json!({"scope": "desktop", "keys": ["ctrl", " "]})),
        ] {
            let got = assist.answered(|| false, tool, Some(&call), Route::Driver, no_foreground.clone()).await.unwrap();
            assert_eq!(got, no_foreground, "{tool} {call}");
        }
        *answer.lock().unwrap() = "window 7 2 3 1280 800".to_owned();
        let ambiguous = assist
            .answered(
                || false,
                "press_key",
                Some(&json!({"scope": "desktop", "key": "enter"})),
                Route::Driver,
                no_foreground.clone(),
            )
            .await
            .unwrap();
        assert_eq!(ambiguous, no_foreground);
    }

    #[tokio::test]
    async fn scrolls_the_driver_refuses_without_a_screenshot_or_x11_go_to_the_display() {
        let (assist, lines, _dir) = on_display("scroll-fallback", "ok");
        let mut places = assist.places();
        let window = json!({"pid": 7, "window_id": 2});
        assist.answered(|| false, "get_window_state", Some(&window), Route::Driver, snapshot(1.0)).await.unwrap();

        let no_shot = json!({
            "content": [{"type": "text", "text": "No screenshot frame for window 2"}],
            "isError": true,
            "structuredContent": {"code": NO_SCREENSHOT, "reason": "no_screenshot", "pid": 7, "window_id": 2},
        });
        let by_pixels =
            json!({"pid": 7, "window_id": 2, "x": 550, "y": 400, "direction": "down", "amount": 2, "by": "page"});
        let answer =
            assist.answered(|| false, "scroll", Some(&by_pixels), Route::Driver, no_shot.clone()).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");
        assert_eq!(answer["content"][0]["text"], "Scrolled down 6 ticks (focus-free via cua-compositor).");
        assert_eq!(answer["structuredContent"]["screen_point"], json!([550, 400]));
        assert_eq!(*places.borrow_and_update(), Some((550, 400)));

        let no_x11 = json!({
            "content": [{"type": "text", "text": format!("cannot inject input: {NO_X11}")}],
            "isError": true,
        });
        let by_element = json!({"element_token": "s0000002a:3", "direction": "left"});
        let answer =
            assist.answered(|| false, "scroll", Some(&by_element), Route::Driver, no_x11.clone()).await.unwrap();
        assert_eq!(answer["content"][0]["text"], "Scrolled left 3 ticks (focus-free via cua-compositor).");
        assert_eq!(*places.borrow_and_update(), Some((140, 215)));

        assert_eq!(*lines.lock().unwrap(), ["s root:7 w 550 400 6 0 15.0", "s root:7 o 140 215 3 1 -15.0"],);

        // Unknown directions, unread windows, desktop scope, and human control stay refused or blocked.
        for call in [
            json!({"pid": 7, "window_id": 2, "x": 550, "y": 400, "direction": "diagonal"}),
            json!({"pid": 7, "window_id": 2, "x": 550, "y": 400, "direction": "up", "by": "paragraph"}),
            json!({"scope": "desktop", "x": 550, "y": 400, "direction": "down"}),
        ] {
            let got = assist.answered(|| false, "scroll", Some(&call), Route::Driver, no_shot.clone()).await.unwrap();
            assert_eq!(got, no_shot, "{call}");
        }
        assert!(matches!(
            assist.answered(|| true, "scroll", Some(&by_pixels), Route::Driver, no_shot).await,
            Err(CallError::Blocked)
        ));
    }

    #[tokio::test]
    async fn an_observation_in_run_steps_is_remembered_whether_the_batch_succeeded_or_stopped_on_a_failing_step() {
        let (assist, lines, _dir) = on_display("observed-batch", "ok");
        let mut state = snapshot(0.5)["structuredContent"].clone();
        state["pid"] = json!(11);
        state["snapshot_id"] = json!("s00000030");
        state["elements"][0]["element_token"] = json!("s00000030:3");
        let succeeded = json!({
            "content": [{"type": "text", "text": "1/1 ok"}],
            "structuredContent": {"ok": true, "observation": {"ok": true, "tool": "get_window_state", "state": state}},
        });
        assist.answered(|| false, "run_steps", None, Route::Driver, succeeded).await.unwrap();

        let (route, _) = routed(&assist, json!({"element_token": "s00000030:3", "text": "é"}));
        assert_eq!(route, Route::Text { text: "é".into(), pid: 11 });

        let no_x11 = json!({
            "content": [{"type": "text", "text": format!("cannot inject input: {NO_X11}")}],
            "isError": true,
        });
        let click = json!({"element_token": "s00000030:3"});
        let answer = assist.answered(|| false, "click", Some(&click), Route::Driver, no_x11.clone()).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");

        // A failing batch (`isError: true`) that still carries a valid `get_window_state` observation (such as `observe`
        // or an automatic blocking-dialog read) is remembered while keeping the batch's error result intact.
        let mut dialog_state = snapshot(0.5)["structuredContent"].clone();
        dialog_state["pid"] = json!(11);
        dialog_state["snapshot_id"] = json!("s00000031");
        dialog_state["elements"][0]["element_token"] = json!("s00000031:3");
        let failed_batch = json!({
            "content": [{"type": "text", "text": "step 0 failed"}],
            "isError": true,
            "structuredContent": {
                "ok": false,
                "failed_step": 0,
                "observation": {"ok": true, "tool": "get_window_state", "state": dialog_state},
            },
        });
        let returned = assist.answered(|| false, "run_steps", None, Route::Driver, failed_batch.clone()).await.unwrap();
        assert_eq!(returned, failed_batch);

        let dialog_click = json!({"element_token": "s00000031:3"});
        let answer = assist.answered(|| false, "click", Some(&dialog_click), Route::Driver, no_x11).await.unwrap();
        assert_eq!(answer["isError"], Value::Null, "{answer}");
        assert_eq!(*lines.lock().unwrap(), ["c root:11 o 140 215 1 272", "c root:11 o 140 215 1 272"]);
    }
}
