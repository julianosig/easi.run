//! Input into the browser: the agent's virtual devices and injection socket, and the person's control stream.
//!
//! Every path ends in the same seat. Agent input is refused while a person holds the control lease; a person's input
//! is accepted only from the lease holder's connection at the current lease epoch (see [`Lease`]).

use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use calloop::RegistrationToken;
use calloop::timer::{TimeoutAction, Timer};
use display_protocol::{Message, keys};
use smithay::backend::input::{
    AbsolutePositionEvent, Axis, AxisSource, ButtonState, Event, InputEvent, InputTime, KeyState, PointerAxisEvent,
    PointerButtonEvent, PointerMotionEvent,
};
use smithay::input::SeatHandler;
use smithay::input::keyboard::{FilterResult, KeyboardHandle, Keycode};
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::{SurfaceAttributes, with_states};
use smithay::wayland::shell::xdg::ShellClient;
use smithay::wayland::virtual_pointer::VirtualPointerBackend;
use wayland_server::Resource;

use crate::limits;
use crate::pace::{Act, Beat, Typist};
use crate::state::{ClientState, Data, State};

pub const BTN_LEFT: u32 = 0x110;
pub const BTN_RIGHT: u32 = 0x111;
pub const BTN_MIDDLE: u32 = 0x112;
/// The last evdev mouse button (`BTN_TASK`); the mouse buttons run from [`BTN_LEFT`] to it.
const BTN_TASK: u32 = 0x117;

/// Whether `code` is an evdev mouse button, the only codes the seat's pointer is pressed with.
pub fn is_mouse_button(code: u32) -> bool {
    (BTN_LEFT..=BTN_TASK).contains(&code)
}

/// Who may inject input. `epoch` changes on every grant and every revocation; input fenced by another epoch is
/// refused.
#[derive(Debug, Default)]
pub struct Lease {
    pub epoch: u32,
    /// The viewer connection that holds control, when a person holds it.
    pub holder: Option<u64>,
    /// The admin's link for the agent's files (`Link::AgentFiles`), which files go to while no person holds control.
    pub files: Option<u64>,
    /// The page title that link was last told (see `shell::report_title`).
    pub title: Option<String>,
}

impl Lease {
    /// Whether `conn` holds control at `epoch`: anything fenced by an older epoch or another connection is stale.
    pub fn holds(&self, conn: u64, epoch: u32) -> bool {
        self.holder == Some(conn) && self.epoch == epoch
    }

    /// The connection files belong to, and the current epoch: the person holding control, or else the agent's files
    /// link.
    pub fn current(&self) -> Option<(u64, u32)> {
        self.holder.or(self.files).map(|conn| (conn, self.epoch))
    }

    /// Whether `conn` is where files go at `epoch` (see [`Lease::current`]).
    pub fn holds_files(&self, conn: u64, epoch: u32) -> bool {
        self.current() == Some((conn, epoch))
    }
}

/// The agent acts only while no person holds control.
pub fn agent_may_act(state: &State) -> bool {
    state.lease.holder.is_none()
}

/// The topmost visible surface that takes input at an output point, with that surface's origin. A surface takes input
/// within its input region (`wl_surface.set_input_region`), the whole surface when it set none: Chromium gives its
/// subsurfaces and tooltips an empty one, so the pointer goes through them to what is below.
pub fn surface_under(state: &State, x: f64, y: f64) -> Option<(WlSurface, Point<f64, Logical>)> {
    crate::shell::scene(state)
        .into_iter()
        .rev()
        .find(|(surface, rect)| rect.contains(x, y) && takes_input(surface, x - rect.x as f64, y - rect.y as f64))
        .map(|(surface, rect)| (surface, (rect.x as f64, rect.y as f64).into()))
}

/// Whether the surface-local point lies in `surface`'s input region.
fn takes_input(surface: &WlSurface, x: f64, y: f64) -> bool {
    with_states(surface, |states| {
        let mut attributes = states.cached_state.get::<SurfaceAttributes>();
        let region = attributes.current().input_region.as_ref();
        region.is_none_or(|region| region.contains((x.floor() as i32, y.floor() as i32)))
    })
}

pub fn clamp_to_output(state: &State, x: f64, y: f64) -> (f64, f64) {
    let (w, h) = state.output_size();
    (x.clamp(0.0, w as f64 - 1.0), y.clamp(0.0, h as f64 - 1.0))
}

/// Moves the pointer for a person or an agent; while files are dragged over or dropped on the page, only that drag
/// moves it.
pub fn pointer_move(state: &mut State, x: f64, y: f64) {
    if crate::drop::dragging_files(state) {
        return;
    }
    move_pointer(state, x, y);
}

/// The scene shown changed (another toplevel raised, mapped or gone) or a button is next: the pointer's focus goes to
/// what is under it now, where it is, so a press with no motion reaches the window shown, never a hidden one, at the
/// point under the pointer even once that surface moved. Through smithay's motion, so a press's grab keeps its surface;
/// while files are dragged, that drag keeps the pointer. Nothing is sent when the client already has it there: a page
/// would hear a move that goes nowhere around every click, which no hand makes.
pub fn refresh_pointer_focus(state: &mut State) {
    let Some(pointer) = state.seat.get_pointer() else { return };
    if crate::drop::dragging_files(state) {
        return;
    }
    let at = pointer.current_location();
    let focus = surface_under(state, at.x, at.y);
    let had = pointer.current_focus() == focus.as_ref().map(|(surface, _)| surface.clone());
    if !pointer.is_grabbed() && had && state.pointer_on == focus {
        return;
    }
    state.pointer_on = focus.clone();
    let event = MotionEvent { location: at, serial: state.next_serial(), time: InputTime::now() };
    pointer.motion(state, focus, &event);
    pointer.frame(state);
}

pub fn move_pointer(state: &mut State, x: f64, y: f64) {
    // A NaN would pass the clamp below and become the pointer's location.
    if !x.is_finite() || !y.is_finite() {
        return;
    }
    let Some(pointer) = state.seat.get_pointer() else { return };
    let (x, y) = clamp_to_output(state, x, y);
    let focus = surface_under(state, x, y);
    state.pointer_on = focus.clone();
    let event = MotionEvent { location: (x, y).into(), serial: state.next_serial(), time: InputTime::now() };
    pointer.motion(state, focus, &event);
    pointer.frame(state);
    // A drag's icon follows the pointer in the picture.
    if state.drag_icon.is_some() {
        state.schedule_frame();
    }
    crate::stream::pointer_moved(state);
}

/// Ends what the previous holder's pointer started: a press's click grab (so a late request to drag from it finds no
/// press), a drag the browser started from it, with its icon, and the buttons still held, released where the pointer
/// is, as if the previous holder lifted them at the handoff (the browser keeps a captured button down until it sees
/// the release, so a hidden release would leave it stuck), so the next holder starts with every button up. The keys
/// the person, the injection socket and the agent's virtual keyboards still hold are released the same way: a Control
/// left down would turn the next holder's typing into shortcuts. A locked Caps Lock is unlocked too, so the next
/// holder's shortcuts are not chorded with it. Text still to type, and the input behind it, are dropped first.
///
/// Returns the refusals owed to what waited for the dropped text, for the caller to send once the whole lease change
/// is done: an injection connection told then serves the lines it buffered behind the text, and a press among them
/// sent mid-change would be released by the rest of it.
pub fn end_grabs(state: &mut State) -> impl FnOnce(&mut State) + use<> {
    use smithay::input::keyboard::KeyboardSource;
    let waiting = drop_typing(state);
    if let Some(keyboard) = state.seat.get_keyboard() {
        keyboard.release_source(state, KeyboardSource::MAIN);
        for id in std::mem::take(&mut state.agent_keyboards) {
            keyboard.release_source(state, KeyboardSource::Auxiliary(id));
        }
    }
    unlock_modifiers(state);
    if let Some(pointer) = state.seat.get_pointer() {
        if pointer.is_grabbed() {
            pointer.unset_grab(state, state.next_serial(), InputTime::now());
        }
        state.drag_icon = None;
        for button in std::mem::take(&mut state.buttons) {
            press(state, button, false);
        }
    }
    move |state: &mut State| {
        for then in waiting {
            then(state, Err("control-held"));
        }
    }
}

/// Presses or releases a button for a person or an agent; while files are dragged over or dropped on the page none
/// is, so nothing drops them early. The scene may have changed since the pointer last moved (a popup gone, say), and
/// the last release ends a press's grab, which leaves the focus on the surface it held: so, unless a grab holds the
/// pointer, its focus is first what is under it now, and again after a release.
pub fn pointer_button(state: &mut State, button: u32, pressed: bool) {
    if crate::drop::dragging_files(state) {
        return;
    }
    refresh_ungrabbed(state);
    press(state, button, pressed);
    if !pressed {
        refresh_ungrabbed(state);
    }
}

/// [`refresh_pointer_focus`], unless a grab holds the pointer.
fn refresh_ungrabbed(state: &mut State) {
    if state.seat.get_pointer().is_some_and(|pointer| !pointer.is_grabbed()) {
        refresh_pointer_focus(state);
    }
}

/// Presses or releases a button, whatever drag is under way: the files' drop releases its own grab with it.
pub fn press(state: &mut State, button: u32, pressed: bool) {
    let Some(pointer) = state.seat.get_pointer() else { return };
    state.buttons.retain(|&b| b != button);
    if pressed {
        state.buttons.push(button);
    }
    let event = ButtonEvent {
        serial: state.next_serial(),
        time: InputTime::now(),
        button,
        state: if pressed { ButtonState::Pressed } else { ButtonState::Released },
    };
    pointer.button(state, &event);
    pointer.frame(state);
}

/// Scrolls by `dx`, `dy` pixels. The high-resolution wheel amount carries the pixels themselves: Chromium scrolls one
/// pixel per v120 unit and prefers that amount over the axis value, so a fixed notch of 120 per event turned every
/// small trackpad delta into a 120-pixel jump.
pub fn pointer_scroll(state: &mut State, dx: f64, dy: f64) {
    axis(state, dx, dy, |amount| amount.round() as i32);
}

/// Scrolls one wheel notch per direction, whatever the axis value: the automation agent's virtual-pointer convention.
/// As for a button, the scene may have changed since the pointer last moved (a popup gone, say): the wheel goes to
/// what is under the pointer now, unless a grab holds it.
pub fn pointer_notch(state: &mut State, dx: f64, dy: f64) {
    refresh_ungrabbed(state);
    axis(state, dx, dy, |amount| if amount < 0.0 { -120 } else { 120 });
}

fn axis(state: &mut State, dx: f64, dy: f64, v120: impl Fn(f64) -> i32) {
    let Some(pointer) = state.seat.get_pointer() else { return };
    let mut frame = AxisFrame::new(InputTime::now()).source(AxisSource::Wheel);
    for (axis, amount) in [(Axis::Horizontal, dx), (Axis::Vertical, dy)] {
        if amount != 0.0 {
            frame = frame.value(axis, amount).v120(axis, v120(amount));
        }
    }
    pointer.axis(state, frame);
    pointer.frame(state);
}

/// Presses and releases `evdev_code`.
pub fn tap(state: &mut State, evdev_code: u32) {
    key(state, evdev_code, true);
    key(state, evdev_code, false);
}

/// Presses or releases a Linux evdev key on the seat keyboard.
pub fn key(state: &mut State, evdev_code: u32, pressed: bool) {
    let Some(keyboard) = state.seat.get_keyboard() else { return };
    let serial = state.next_serial();
    let time = InputTime::now();
    let key_state = if pressed { KeyState::Pressed } else { KeyState::Released };
    keyboard
        .input::<(), _>(state, Keycode::new(evdev_code + 8), key_state, serial, time, |_, _, _| FilterResult::Forward);
}

pub fn agent_pointer_event(state: &mut State, event: InputEvent<VirtualPointerBackend>) {
    if !agent_may_act(state) {
        return;
    }
    match event {
        InputEvent::PointerMotion { event } => {
            let Some(pointer) = state.seat.get_pointer() else { return };
            let at = pointer.current_location() + event.delta();
            pointer_move(state, at.x, at.y);
        }
        InputEvent::PointerMotionAbsolute { event } => {
            let (w, h) = state.output_size();
            let at = event.position_transformed((w as i32, h as i32).into());
            pointer_move(state, at.x, at.y);
        }
        // Only mouse buttons: another code is no button a page knows, and each one held would grow the held buttons.
        InputEvent::PointerButton { event } if is_mouse_button(event.button_code()) => {
            pointer_button(state, event.button_code(), event.state() == ButtonState::Pressed);
        }
        InputEvent::PointerAxis { event } => {
            // As for a notch: to what is under the pointer now.
            refresh_ungrabbed(state);
            let Some(pointer) = state.seat.get_pointer() else { return };
            let mut frame = AxisFrame::new(event.time()).source(event.source());
            for axis in [Axis::Horizontal, Axis::Vertical] {
                if let Some(amount) = event.amount(axis) {
                    frame = frame.value(axis, amount);
                }
                if let Some(v120) = event.amount_v120(axis) {
                    frame = frame.v120(axis, v120 as i32);
                }
            }
            pointer.axis(state, frame);
            pointer.frame(state);
        }
        _ => {}
    }
}

/// DOM `MouseEvent.button` numbering to evdev buttons.
fn dom_button(button: u8) -> u32 {
    match button {
        1 => BTN_MIDDLE,
        2 => BTN_RIGHT,
        _ => BTN_LEFT,
    }
}

/// A person's input from a viewer connection, applied only for the lease holder at the current epoch. Input that acts
/// on the seat waits behind text still being typed, so it lands where the text ends (a click after a long text does
/// not move the caret before the text is in).
pub fn person_input(state: &mut State, conn: u64, message: Message) {
    let seat = matches!(
        message,
        Message::Pointer { .. }
            | Message::Wheel { .. }
            | Message::Key { .. }
            | Message::Clipboard { .. }
            | Message::FileDrop { .. }
            | Message::FileDrag { .. }
            | Message::FileDragEnd { .. }
    );
    if !(seat && typing(state)) {
        return apply_person_input(state, conn, message);
    }
    if state.typing.behind.len() >= MAX_BEHIND {
        tracing::warn!(conn, "dropped input behind text still being typed");
        return;
    }
    state.typing.behind.push_back((conn, message));
}

/// Whether `message`, from the person holding control, can ask the page for a download (a press of a key other than a
/// modifier or a lock, or of a button, composed text, a paste, a drop): from then on, a download that begins may be
/// theirs. A modifier or lock alone asks nothing, and a trackpad's pinch comes as a Control press.
fn asks_the_page(message: &Message) -> bool {
    use display_protocol::{KeyKind, PointerKind};
    match message {
        Message::Key { kind: KeyKind::Down, code, .. } => {
            *code <= keys::MAX && !keys::MODIFIERS.contains(code) && !keys::LOCKS.contains(code)
        }
        Message::Key { kind: KeyKind::Text, .. }
        | Message::Pointer { kind: PointerKind::Down, .. }
        | Message::Clipboard { .. }
        | Message::FileDrop { .. } => true,
        _ => false,
    }
}

fn apply_person_input(state: &mut State, conn: u64, message: Message) {
    use display_protocol::{KeyKind, PointerKind};
    let Some(epoch) = message.lease_epoch() else { return };
    let held =
        if message.is_file_transfer() { state.lease.holds_files(conn, epoch) } else { state.lease.holds(conn, epoch) };
    if !held {
        tracing::warn!(conn, epoch, current = state.lease.epoch, "refused input from a connection without the lease");
        return;
    }
    if asks_the_page(&message) {
        crate::files::person_acted(state);
    }
    match message {
        Message::Pointer { kind, button, x, y, .. } => {
            pointer_move(state, f64::from(x), f64::from(y));
            if kind != PointerKind::Move {
                pointer_button(state, dom_button(button), kind == PointerKind::Down);
            }
        }
        Message::Wheel { x, y, dx, dy, .. } => {
            pointer_move(state, f64::from(x), f64::from(y));
            pointer_scroll(state, f64::from(dx), f64::from(dy));
        }
        // The decoder refused a press or release without a code.
        Message::Key { kind: kind @ (KeyKind::Down | KeyKind::Up), code, .. } if code <= keys::MAX => {
            key(state, code.into(), kind == KeyKind::Down)
        }
        Message::Key { kind: KeyKind::Text, text, .. } => type_text(state, &text),
        Message::Clipboard { text, .. } => paste(state, text),
        Message::FileRead { file, offset, .. } => crate::files::read(state, conn, file, offset),
        Message::FileCancel { file, .. } => crate::files::cancel(state, conn, file),
        Message::UploadStart { upload, size, name, .. } => {
            crate::uploads::start(state, conn, epoch, upload, size, &name)
        }
        Message::UploadData { upload, offset, data, .. } => {
            crate::uploads::data(state, conn, epoch, upload, offset, &data)
        }
        Message::FileChoose { request, uploads, .. } => crate::uploads::choose(state, conn, epoch, request, uploads),
        Message::FileDrop { x, y, uploads, .. } => crate::drop::drop_files(state, conn, epoch, x, y, uploads),
        Message::FileDrag { x, y, types, .. } => crate::drop::drag_files(state, conn, epoch, x, y, types),
        Message::FileDragEnd { .. } => crate::drop::drag_ended(state),
        Message::RecordStart { recording, layout, camera, microphone, page_sound, .. } => {
            let request = crate::recording::Request { id: recording, layout, camera, microphone, page_sound };
            crate::recording::start(state, conn, request)
        }
        Message::RecordCamera { recording, timestamp_us, jpeg, .. } => {
            crate::recording::camera(state, conn, recording, timestamp_us, jpeg)
        }
        Message::RecordMicrophone { recording, timestamp_us, payload, .. } => {
            crate::recording::microphone(state, conn, recording, timestamp_us, payload)
        }
        Message::RecordStop { recording, .. } => crate::recording::stop(state, conn, recording),
        Message::RecordLayout { recording, layout, .. } => crate::recording::layout(state, conn, recording, layout),
        _ => {}
    }
}

/// Replaces the browser's clipboard with the person's text, as a selection the compositor owns, and pastes it once.
fn paste(state: &mut State, text: String) {
    const KEY_LEFTCTRL: u32 = keys::LEFTCTRL as u32;
    const KEY_V: u32 = keys::V as u32;
    let mime_types = crate::copy::TEXT_TYPES.map(String::from).to_vec();
    smithay::wayland::selection::data_device::set_data_device_selection(
        &state.dh,
        &state.seat,
        mime_types,
        std::sync::Arc::from(text),
    );
    // The selection event reaches the focused client before these keys, on the same connection. A Control the person
    // already holds (their own paste shortcut) stays held: releasing it here would turn their next chord into typing.
    let held = state.seat.get_keyboard().is_some_and(|keyboard| keyboard.modifier_state().ctrl);
    if !held {
        key(state, KEY_LEFTCTRL, true);
    }
    tap(state, KEY_V);
    if !held {
        key(state, KEY_LEFTCTRL, false);
    }
}

/// Strokes typed in one event-loop turn. Every key event goes into the browser's socket pair before the relay can
/// forward any of it, so a whole long text at once (some 2,000 letters, or 650 with Shift) filled the pair and the
/// library's bounded buffer, and the library disconnected the browser. A slice this size stays far below the pair's
/// room with Shift around every key.
const STROKES_PER_TURN: usize = 256;
/// What a keymap switch counts for against [`STROKES_PER_TURN`]. The keyboard compiles each keymap it is given (some
/// 2 ms), and so does the browser for each one it receives; smithay compiles from text only, so a compiled keymap
/// cannot be kept for the next time a character comes back. A text of ever different characters (Chinese, or accents
/// in turn) therefore switches at most 8 times per turn instead of holding the loop half a second per slice.
const SWITCH_COST: usize = 32;
/// The pause between two slices of a long text, so the relay forwards one before the next is typed.
const TYPING_PAUSE: Duration = Duration::from_millis(2);
/// Unread events of the window typed into past which the next slice waits for it to read them: an eighth of the bytes
/// and a quarter of the descriptors the relay keeps for a client before it disconnects it. A browser stops reading for
/// a garbage collection or a busy page, and at full speed a text passed the relay's bound in some 170 ms of that. A
/// slice adds at most some 24 KiB (Shift around each key) or 32 descriptors (8 keymap switches, each to all of a
/// client's [`limits::MAX_KEYBOARDS`] keyboards), and one more slice may still be on its way to the relay, so a window
/// that stops reading stays far within both bounds.
const UNREAD_LOW_WATER_BYTES: usize = limits::MAX_PENDING_EVENT_BYTES / 8;
const UNREAD_LOW_WATER_FDS: usize = limits::MAX_PENDING_EVENT_FDS / 4;
/// How long text may wait at once for a window that stops reading before it is dropped: far longer than a browser's
/// pauses. A window that reads steadily but slowly (a busy page, a rich-text editor) is waited for again and again,
/// until [`TYPING_BUDGET`] since the agent's line began, its own typing and every wait together: by the clock, since
/// what a text takes to type is not told by its length (a character the keymap has no key for costs a keymap of its
/// own), and within [`LINE_BUDGET`], whatever the text. The pauses of a text typed key by key (see [`crate::pace`])
/// count for neither: they have a budget of their own, and the two together stay inside the pinned driver's 20 s wait.
/// Text that is no agent's line (a person's) has [`MAX_STALL`] in all, as nothing waits on its answer.
const MAX_STALL: Duration = Duration::from_secs(2);
const TYPING_BUDGET: Duration = Duration::from_millis(4500);
/// How long the browser has to say it has handled an agent's keys (see [`settle`]) before their line is answered all
/// the same, as it was before the display waited for that: far longer than a page takes to answer a key, and what is
/// left of [`LINE_BUDGET`] if that is less.
const SETTLE_WAIT: Duration = Duration::from_millis(1500);
/// What an agent's keyboard line may take in all, its text typed and its keys handled, but for its own pauses (see
/// [`TYPING_BUDGET`]).
const LINE_BUDGET: Duration = Duration::from_millis(4700);
/// A person's seat input kept behind text still being typed: far more than a person sends in the milliseconds a text
/// takes, so only a flood is dropped, and the pastes it can hold stay within 16 MiB.
const MAX_BEHIND: usize = 256;

/// One character to type: an ASCII key (with Shift or not) or a character the spare key types.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stroke {
    /// The key and whether it needs Shift.
    Ascii((u32, bool)),
    Spare(char),
}

/// What waits for typed text, told whether the text went in, or why not.
type WhenTyped = Box<dyn FnOnce(&mut State, Result<(), &'static str>)>;

/// Text being typed a slice per turn (see [`STROKES_PER_TURN`]), with what waits for it.
#[derive(Default)]
pub struct Typing {
    strokes: VecDeque<Stroke>,
    /// The rhythm of an agent's short text, typed key by key (see [`crate::pace`]): the key under way, what is left of
    /// it to do, and the pauses the agent's line took so far.
    typist: Option<Typist>,
    striking: Option<Stroke>,
    beats: VecDeque<(Duration, Beat)>,
    rested: Duration,
    /// What is left of the agent's gesture, and its timer (see [`crate::pace::play`]).
    pub acts: VecDeque<(Duration, Act)>,
    pub playing: Option<RegistrationToken>,
    /// The number of the launcher's answer the gesture waits for (see [`crate::pace::aimed`]).
    pub aiming: Option<u32>,
    /// The character the spare key types now, when the keyboard left the base keymap.
    spare: Option<char>,
    /// A person's seat input that came while text was being typed, applied in order once it is in.
    behind: VecDeque<(u64, Message)>,
    /// Called once the text is typed or dropped, with why (the injection socket's refusal): the injection socket's
    /// answers.
    waiting: Vec<WhenTyped>,
    /// The next slice's timer, while text, input, or an answer waits for it.
    timer: Option<RegistrationToken>,
    /// Since when the text waits without the window reading any of its unread events (with the unread counts seen
    /// while waiting), and how long it waited before that since the last text was in (see [`UNREAD_LOW_WATER_BYTES`]).
    stalled: Option<(Instant, (usize, usize))>,
    waited: Duration,
    /// The window the agent's text is for, while it is typed: its toplevel and that toplevel's client. Each slice goes
    /// only while that toplevel is the one shown and the keyboard's focus is its client's (a popup of it included).
    target: Option<(WlSurface, wayland_server::Client)>,
    /// Whether another toplevel showed since the agent's line under way began (see [`let_go`]): the line ends there, even
    /// when its own shows again.
    pub cut: bool,
    /// Since when an agent's line runs whose keys the browser has not been asked about yet, and whether any of them
    /// is one the browser itself may act on (see [`agent_keys`]).
    agent_keys: Option<(Instant, bool)>,
    /// The wait for the browser to have handled an agent's keys (see [`settle`]), and the number of the last one.
    settling: Option<Settling>,
    settles: u32,
}

impl Typing {
    /// The uploads the drops waiting behind the text name: they are dropped once it is in.
    pub fn dropping(&self) -> impl Iterator<Item = u32> + '_ {
        self.behind
            .iter()
            .flat_map(|(_, message)| match message {
                Message::FileDrop { uploads, .. } => uploads.as_slice(),
                _ => &[],
            })
            .copied()
    }
}

/// A wait for the browser to have handled an agent's keys: its number, the browser's shell client and whether this
/// wait's own ping went to it, whether the launcher was asked (the ping answered), and the timer that ends the wait.
struct Settling {
    serial: u32,
    client: ShellClient,
    /// Whether the keys may be the browser's to act on: the launcher is then asked for a frame too.
    strict: bool,
    pinged: bool,
    asked: bool,
    timer: RegistrationToken,
}

/// Whether text is still to be typed over the next turns, the agent's gesture is under way, or the browser still has an
/// agent's keys to handle.
pub fn typing(state: &State) -> bool {
    let Typing { strokes, beats, acts, settling, .. } = &state.typing;
    !strokes.is_empty() || !beats.is_empty() || !acts.is_empty() || settling.is_some()
}

/// The agent's gesture is done, or ended by what `done` says: what waited for it goes on once the browser has handled
/// its keys, if it had any.
pub fn played(state: &mut State, done: Result<(), &'static str>) {
    match done {
        Ok(()) => settle(state),
        Err(_) => state.typing.agent_keys = None,
    }
    text_done(state, done);
}

/// An agent's line sent keys (pressed now, or text still being typed): its answer, and the lines behind it, wait for
/// the browser to have handled them (see [`settle`]). `browser` says they may be the browser's own to act on (a named
/// key, a shortcut), which it does only once the page gave them back; text is the page's, which takes it in order.
pub fn agent_keys(state: &mut State, browser: bool) {
    let (_, strict) = state.typing.agent_keys.get_or_insert_with(|| (Instant::now(), false));
    *strict |= browser;
}

/// An agent's named key or shortcut begins, for the toplevel shown now alone.
pub fn agent_chord(state: &mut State) {
    state.hand.target = crate::inject::shown(state);
    state.typing.cut = false;
    agent_keys(state, true);
}

/// Starts the wait for the browser to have handled the agent's keys, once they are all in: what waits for typed text
/// then waits for this too (see [`typing`]).
///
/// While a page has the keyboard, the browser sends it every key at once and learns only from the page's answer that
/// a key was left for it: a shortcut that moves the focus (to the address bar, say) moves it then, and keys that
/// reached the browser before that answer went to the page and are lost. So an agent's line is answered only once the
/// browser has handled its keys: the browser's shell is pinged, and its pong says it read the keys and passed them
/// on; the launcher is then asked to have every page and frame run to where those keys are behind it, twice over
/// (`settle` of `easi_files_v1`, `Pages::settle` in the launcher, which changes nothing a page can read), and says
/// `settled` once each answered, by when the browser has had the pages' answers to the keys in every case measured
/// (Chromium offers nothing that says so by construction without the page seeing it). After keys the browser itself
/// may act on (a named key, a shortcut), a page that shows also draws a frame first: a page that has just started is
/// often still giving its main thread the keys when asked plainly. One frame's time, for those lines alone.
/// A browser that does not say so within [`SETTLE_WAIT`] is waited for no longer, and the line is answered as it
/// always was. Nothing to wait for (no browser window, a launcher that does not settle, no time left) starts no wait.
pub fn settle(state: &mut State) {
    if state.typing.agent_keys.is_none() || typing(state) {
        return;
    }
    let (began, strict) = state.typing.agent_keys.take().unwrap_or_else(|| (Instant::now(), false));
    let rested = std::mem::take(&mut state.typing.rested);
    let left = LINE_BUDGET.saturating_sub(began.elapsed().saturating_sub(rested)).min(SETTLE_WAIT);
    let settles = state.files.launcher.as_ref().is_some_and(|launcher| launcher.version() >= SETTLE_SINCE);
    let Some(client) = state.browser_toplevel().map(|top| top.surface.client()).filter(|_| settles && !left.is_zero())
    else {
        return;
    };
    state.typing.settles = state.typing.settles.wrapping_add(1);
    let serial = state.typing.settles;
    // A ping an earlier wait left unanswered is still on its way back: this wait's own goes once that pong came.
    let pinged = client.send_ping(state.next_serial()).is_ok();
    let timer = state.handle.insert_source(Timer::from_duration(left), move |_, _, data: &mut Data| {
        if data.state.typing.settling.as_ref().is_some_and(|settling| settling.serial == serial) {
            tracing::debug!("the browser did not say in time that it handled the agent's keys");
            // This timer ends with its callback: only the wait is taken.
            data.state.typing.settling = None;
            text_done(&mut data.state, Ok(()));
        }
        TimeoutAction::Drop
    });
    match timer {
        Ok(timer) => state.typing.settling = Some(Settling { serial, client, strict, pinged, asked: false, timer }),
        Err(e) => tracing::error!(%e, "no timer for the browser's answer; the agent's keys are not waited for"),
    }
}

/// The version of `easi_files_v1` a launcher that settles speaks.
const SETTLE_SINCE: u32 = 2;

/// A shell client answered its ping: the browser, while it is waited for, has read the agent's keys and passed them
/// on, and the launcher is asked to follow them (see [`settle`]).
pub fn pong(state: &mut State, client: &ShellClient) {
    let serial = state.next_serial();
    let Some(settling) = state.typing.settling.as_mut().filter(|s| s.client == *client && !s.asked) else { return };
    if !settling.pinged {
        // An earlier wait's pong: the browser read up to that ping, not yet to these keys.
        settling.pinged = client.send_ping(serial).is_ok();
        if settling.pinged {
            return;
        }
    }
    settling.asked = true;
    let (serial, strict) = (settling.serial, settling.strict);
    match state.files.launcher.as_ref().filter(|launcher| launcher.version() >= SETTLE_SINCE) {
        Some(launcher) => launcher.settle(serial, u32::from(strict)),
        None => settled(state, serial),
    }
}

/// The launcher said the browser has handled the keys of the wait `serial`: what waited for them goes on.
pub fn settled(state: &mut State, serial: u32) {
    if !state.typing.settling.as_ref().is_some_and(|settling| settling.serial == serial && settling.asked) {
        return;
    }
    if let Some(settling) = state.typing.settling.take() {
        state.handle.remove(settling.timer);
    }
    text_done(state, Ok(()));
}

/// Goes on once text is in (or dropped) and nothing is waited for: answers what waited for it and applies the input
/// that came behind it, until that types text of its own or sends keys the browser is to handle first.
fn text_done(state: &mut State, mut typed: Result<(), &'static str>) {
    loop {
        if typing(state) {
            return;
        }
        // The next text has the whole wait again, and a target and a typist of its own.
        (state.typing.stalled, state.typing.waited) = (None, Duration::ZERO);
        (state.typing.target, state.typing.typist) = (None, None);
        restore_keymap(state);
        let waiting = std::mem::take(&mut state.typing.waiting);
        if !waiting.is_empty() {
            let typed = std::mem::replace(&mut typed, Ok(()));
            for then in waiting {
                then(state, typed);
            }
            continue;
        }
        let Some((conn, message)) = state.typing.behind.pop_front() else { return };
        apply_person_input(state, conn, message);
    }
}

/// Calls `then` once the text being typed is in, or with why it was dropped: control changed hands (`control-held`),
/// or the window typed into stopped reading (`target-not-reading`).
pub fn when_typed(state: &mut State, then: impl FnOnce(&mut State, Result<(), &'static str>) + 'static) {
    state.typing.waiting.push(Box::new(then));
}

/// Types composed text: each character the seat's keymap has a key for is pressed with that key; any other is typed
/// with the spare key, and the base keymap is restored once the text is in.
pub fn type_text(state: &mut State, text: &str) {
    let strokes = text
        .chars()
        .map(|c| u8::try_from(c).ok().and_then(|b| state.chars.get(b)).map_or(Stroke::Spare(c), Stroke::Ascii));
    type_strokes(state, strokes.collect());
}

/// Types ASCII keys from the [`crate::inject::CharTable`], the injection socket's text, into the toplevel `target`, a
/// short one key by key (see [`crate::pace`]).
pub fn type_ascii_text(state: &mut State, keys: Vec<(u32, bool)>, target: WlSurface) {
    hold_target(state, target);
    state.typing.typist = Typist::of(keys.len(), keys.iter().filter(|(_, shift)| *shift).count());
    type_strokes(state, keys.into_iter().map(Stroke::Ascii).collect());
}

/// Types `text` as [`type_text`] does, into the toplevel `target` alone: the agent's text that the injection socket's
/// `t` cannot carry (its `u`).
pub fn type_text_into(state: &mut State, text: &str, target: WlSurface) {
    hold_target(state, target);
    let shifted = |c: &char| u8::try_from(*c).ok().and_then(|b| state.chars.get(b)).is_some_and(|(_, shift)| shift);
    state.typing.typist = Typist::of(text.chars().count(), text.chars().filter(shifted).count());
    type_text(state, text);
}

/// Holds the text about to be typed to `target`, a toplevel (see [`Typing::target`]): only text the agent targets, and
/// none is typed while the agent's earlier text is (each injection line waits for the text before it).
fn hold_target(state: &mut State, target: WlSurface) {
    state.typing.target = target.client().map(|client| (target, client));
    state.typing.cut = false;
    state.typing.rested = Duration::ZERO;
}

/// Whether the agent's text still reaches the window it is for (see [`Typing::target`]); always so for a person's.
pub fn target_kept(state: &State) -> bool {
    let Some((toplevel, client)) = &state.typing.target else { return true };
    let shown = state.browser_toplevel().map(|top| top.surface.wl_surface());
    let focus = state.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus()).and_then(|f| f.client());
    !state.typing.cut && kept((toplevel, client), shown, focus.as_ref())
}

/// `shown` is about to take the keyboard: when the agent's line under way is for another toplevel, the keys it holds are
/// let go while that one still has it, and its next key ends it.
pub fn let_go(state: &mut State, shown: Option<&WlSurface>) {
    let keys = state.typing.acts.iter().any(|(_, act)| matches!(act, Act::Key(..)));
    let text = state.typing.target.as_ref().map(|(toplevel, _)| toplevel);
    if text.or(state.hand.target.as_ref().filter(|_| keys)).is_none_or(|target| Some(target) == shown) {
        return;
    }
    state.typing.cut = true;
    if let Some(keyboard) = state.seat.get_keyboard() {
        keyboard.release_source(state, smithay::input::keyboard::KeyboardSource::MAIN);
    }
}

/// Whether a target (its toplevel and client) is the toplevel `shown` and holds the keyboard's `focus`.
fn kept<S: PartialEq, C: PartialEq>(target: (&S, &C), shown: Option<&S>, focus: Option<&C>) -> bool {
    shown == Some(target.0) && focus == Some(target.1)
}

/// Types a slice now and the rest over the next turns, after any text already waiting. A window still behind on the
/// events of a text before waits for its first slice too.
fn type_strokes(state: &mut State, strokes: Vec<Stroke>) {
    state.typing.strokes.extend(strokes);
    if state.typing.timer.is_some() {
        return;
    }
    if state.typing.typist.is_none() && focus_behind(state).is_none() {
        type_slice(state);
    }
    if state.typing.strokes.is_empty() {
        (state.typing.target, state.typing.typist) = (None, None);
        restore_keymap(state);
        return;
    }
    let timer = state
        .handle
        .insert_source(Timer::from_duration(TYPING_PAUSE), |_, _, data: &mut Data| next_slice(&mut data.state));
    match timer {
        Ok(timer) => state.typing.timer = Some(timer),
        Err(e) => {
            tracing::error!(%e, "the rest of a text could not be scheduled; it was not typed");
            state.typing.strokes.clear();
            state.typing.typist = None;
            restore_keymap(state);
        }
    }
}

/// Types the next slice, unless the window typed into is behind on its events: the slice then waits for it, without
/// holding the loop, and the text is dropped once it may wait no more (see [`may_wait`]). Once the text is in (or dropped),
/// answers what waits for it and applies the input that came behind it, until that input types text of its own.
fn next_slice(state: &mut State) -> TimeoutAction {
    let mut typed = strike(state);
    if let Some(&(pause, _)) = state.typing.beats.front() {
        return TimeoutAction::ToDuration(pause);
    }
    if state.typing.strokes.is_empty() {
        // The last key of a text typed key by key is in, or the rest of it was dropped.
    } else if !target_kept(state) {
        tracing::warn!(strokes = state.typing.strokes.len(), "dropped the agent's text: its window lost the keyboard");
        state.typing.strokes.clear();
        typed = Err("target-changed");
    } else if let Some(unread) = focus_behind(state) {
        let now = Instant::now();
        let since = match state.typing.stalled {
            Some((since, prev)) if unread.0 < prev.0 || unread.1 < prev.1 => {
                state.typing.waited += now.saturating_duration_since(since);
                state.typing.stalled = Some((now, unread));
                now
            }
            Some((since, prev)) => {
                state.typing.stalled = Some((since, (prev.0.max(unread.0), prev.1.max(unread.1))));
                since
            }
            None => {
                state.typing.stalled = Some((now, unread));
                now
            }
        };
        let stall = now.saturating_duration_since(since);
        let rested = state.typing.rested;
        let line = state.typing.agent_keys.map(|(began, _)| now.saturating_duration_since(began));
        let line = line.map(|line| line.saturating_sub(rested));
        if may_wait(stall, state.typing.waited, line) {
            return TimeoutAction::ToDuration(TYPING_PAUSE);
        }
        tracing::warn!(strokes = state.typing.strokes.len(), "dropped text the window typed into stopped reading");
        state.typing.strokes.clear();
        typed = Err("target-not-reading");
    } else {
        if let Some((since, _)) = state.typing.stalled.take() {
            state.typing.waited += since.elapsed();
        }
        if take_key(state) {
            return TimeoutAction::ToDuration(state.typing.beats.front().map_or(TYPING_PAUSE, |(pause, _)| *pause));
        }
        type_slice(state);
    }
    loop {
        if !state.typing.strokes.is_empty() {
            return TimeoutAction::ToDuration(TYPING_PAUSE);
        }
        // An agent's text is in: what waits for it waits for the browser to have handled it too, off this timer.
        match typed {
            Ok(()) => settle(state),
            Err(_) => state.typing.agent_keys = None,
        }
        // So does one whose line, served by what waited, began a gesture.
        if typing(state) {
            state.typing.timer = None;
            return TimeoutAction::Drop;
        }
        // The text is in or dropped: the next one has the whole wait again, and a target and a typist of its own.
        (state.typing.stalled, state.typing.waited) = (None, Duration::ZERO);
        (state.typing.target, state.typing.typist) = (None, None);
        restore_keymap(state);
        // What waited for the text may type more of its own, which this timer then types.
        let waiting = std::mem::take(&mut state.typing.waiting);
        if !waiting.is_empty() {
            let typed = std::mem::replace(&mut typed, Ok(()));
            for then in waiting {
                then(state, typed);
            }
            continue;
        }
        let Some((conn, message)) = state.typing.behind.pop_front() else {
            state.typing.timer = None;
            return TimeoutAction::Drop;
        };
        apply_person_input(state, conn, message);
    }
}

/// Whether text goes on waiting for a window behind on its events: one that read nothing for `stall` (see
/// [`MAX_STALL`]) is waited for no more; otherwise an agent's line, begun `line` ago, waits until [`TYPING_BUDGET`],
/// and other text until it `waited` [`MAX_STALL`] in all.
fn may_wait(stall: Duration, waited: Duration, line: Option<Duration>) -> bool {
    stall < MAX_STALL
        && match line {
            Some(since_it_began) => since_it_began < TYPING_BUDGET,
            None => waited + stall < MAX_STALL,
        }
}

/// The unread bytes and descriptors of the client with the keyboard focus, when either passes what typing lets wait
/// for it (see [`UNREAD_LOW_WATER_BYTES`]).
fn focus_behind(state: &State) -> Option<(usize, usize)> {
    let focus = state.seat.get_keyboard().and_then(|keyboard| keyboard.current_focus());
    let client = focus.and_then(|surface| surface.client())?;
    let client = client.get_data::<ClientState>()?;
    let (bytes, fds) = (client.unread_bytes.load(Ordering::Relaxed), client.unread_fds.load(Ordering::Relaxed));
    (bytes > UNREAD_LOW_WATER_BYTES || fds > UNREAD_LOW_WATER_FDS).then_some((bytes, fds))
}

/// Takes the next key of a text typed key by key (see [`crate::pace`]), with its pauses: none for a text that goes in
/// slices, or once its typist took all its time, after which the rest goes so. A key that some other modifier would
/// change goes as a slice does it, at once.
fn take_key(state: &mut State) -> bool {
    if state.typing.typist.as_ref().is_some_and(Typist::late) {
        state.typing.typist = None;
    }
    unlock_modifiers(state);
    let alone = state.seat.get_keyboard().is_some_and(|keyboard| keyboard.modifier_state().serialized.depressed == 0);
    let Some(typist) = state.typing.typist.as_mut().filter(|_| alone) else { return false };
    let Some(stroke) = state.typing.strokes.pop_front() else { return false };
    let (code, shift) = match stroke {
        Stroke::Ascii(key) => key,
        Stroke::Spare(_) => (SPARE_KEY, false),
    };
    state.typing.beats = typist.strike(code, shift);
    state.typing.striking = Some(stroke);
    state.typing.rested += state.typing.beats.iter().map(|(pause, _)| *pause).sum::<Duration>();
    true
}

/// Does the next event of the key under way, whose pause is over, and those right behind it. A key not yet pressed goes
/// only while the text still reaches its window: otherwise the rest of the text is dropped, and Shift let go.
fn strike(state: &mut State) -> Result<(), &'static str> {
    const SHIFT: u32 = keys::LEFTSHIFT as u32;
    if let Some((pause, _)) = state.typing.beats.front_mut() {
        *pause = Duration::ZERO;
    }
    while let Some((_, beat)) = state.typing.beats.pop_front_if(|(pause, _)| pause.is_zero()) {
        let stroke = state.typing.striking;
        let code = if let Some(Stroke::Ascii((code, _))) = stroke { code } else { SPARE_KEY };
        match beat {
            Beat::Shift(false) => key(state, SHIFT, false),
            Beat::Up => key(state, code, false),
            Beat::Shift(true) | Beat::Down if !target_kept(state) => {
                let shifted = state.typing.beats.iter().any(|(_, beat)| *beat == Beat::Shift(false));
                tracing::warn!("dropped the agent's text: its window lost the keyboard");
                state.typing.strokes.clear();
                state.typing.beats.clear();
                if shifted {
                    key(state, SHIFT, false);
                }
                return Err("target-changed");
            }
            Beat::Shift(true) => key(state, SHIFT, true),
            Beat::Down => match stroke {
                Some(Stroke::Spare(c)) if spare_key(state, c).is_none() => {}
                _ => key(state, code, true),
            },
        }
    }
    Ok(())
}

fn type_slice(state: &mut State) {
    unlock_modifiers(state);
    let mut budget = STROKES_PER_TURN;
    while budget > 0 {
        let cost = match state.typing.strokes.pop_front() {
            Some(Stroke::Ascii(key)) => {
                type_ascii(state, key);
                1
            }
            Some(Stroke::Spare(c)) if type_unicode(state, c) => SWITCH_COST,
            Some(Stroke::Spare(_)) => 1,
            None => break,
        };
        budget = budget.saturating_sub(cost);
    }
}

/// Drops the text still to type and the input behind it: the previous holder's, at a lease change. Returns what
/// waited for the text, still to be told it was not typed.
fn drop_typing(state: &mut State) -> Vec<WhenTyped> {
    let typing = std::mem::take(&mut state.typing);
    for timer in [typing.timer, typing.playing].into_iter().flatten() {
        state.handle.remove(timer);
    }
    // A wait for the browser ends with the text: its answer, should it still come, is no later wait's.
    if let Some(settling) = typing.settling {
        state.handle.remove(settling.timer);
    }
    state.typing.settles = typing.settles;
    state.typing.spare = typing.spare;
    restore_keymap(state);
    typing.waiting
}

/// Gives the spare key back its base keymap once no text needs it.
fn restore_keymap(state: &mut State) {
    if state.typing.spare.take().is_some()
        && let Some(keyboard) = state.seat.get_keyboard()
        && keyboard.set_keymap_from_string(state, state.chars.keymap.clone()).is_err()
    {
        tracing::error!("the base keymap could not be restored");
    }
}

/// Unlocks Caps Lock and every other locked modifier. Text arrives already cased (a person's keys type through the
/// viewer's own layout and Caps Lock, the agent names its characters), and a locked Caps Lock would invert the case of
/// every letter typed with or without Shift, and of a character the spare key types. Nothing else needs it locked:
/// a person's printable keys arrive as text, and a Caps Lock a Mac viewer pressed may never report its release. A
/// Caps Lock still held down is released first: its Lock would stay depressed, and inverted, after any unlocking.
pub fn unlock_modifiers(state: &mut State) {
    let Some(keyboard) = state.seat.get_keyboard() else { return };
    let caps = Keycode::new(u32::from(keys::CAPSLOCK) + 8);
    if keyboard.pressed_keys().contains(&caps) {
        // Whichever keyboard holds it: the person's and the injection socket's, or one of the agent's virtual ones (a
        // release from another source would be absorbed and leave Lock depressed).
        use smithay::input::keyboard::KeyboardSource;
        let sources = std::iter::once(KeyboardSource::MAIN)
            .chain(state.agent_keyboards.iter().map(|id| KeyboardSource::Auxiliary(*id)))
            .collect::<Vec<_>>();
        for source in sources {
            let serial = state.next_serial();
            keyboard.input_from_source::<(), _>(
                source,
                state,
                caps,
                KeyState::Released,
                serial,
                InputTime::now(),
                |_, _, _| FilterResult::Forward,
            );
        }
    }
    let mods = keyboard.modifier_state().serialized;
    if mods.locked != 0 {
        keyboard.with_xkb_state(state, |mut context| {
            context.set_modifier_mask(mods.depressed, mods.latched, 0, mods.layout_effective)
        });
    }
}

/// Types one ASCII character with its key from the [`crate::inject::CharTable`], with Shift when it needs it.
fn type_ascii(state: &mut State, (code, shift): (u32, bool)) {
    let Some(keyboard) = state.seat.get_keyboard() else { return };
    tap_alone(&keyboard, state, code, shift);
}

/// xkb's modifier mask for Shift: every keymap numbers the eight core modifiers first, Shift at index 0.
const SHIFT_MASK: u32 = 1;

/// Presses and releases `code` with Shift exactly as its character needs and no other modifier, then gives back the
/// modifiers held before. Text arrives already cased and composed while the person may still hold the Shift (or AltGr)
/// that produced it, sent as a key of its own: under that held Shift the seat would type an AZERTY viewer's `75001` as
/// `&%))!` and a German one's `/` as `?`, and a held AltGr (Alt here) would turn an `@` into a shortcut. Setting the
/// mask instead of pressing a Shift key also leaves the person's own Shift held (pressing and releasing the Shift they
/// hold would release it), so a Shift+arrow or Shift+click after the text still extends the selection. The browser is
/// sent the stroke's modifiers before its key and the held ones after it, and resolves the key by them.
fn tap_alone<D: SeatHandler + 'static>(keyboard: &KeyboardHandle<D>, data: &mut D, code: u32, shift: bool) {
    let held = keyboard.modifier_state().serialized;
    let group = held.layout_effective;
    let stroke = if shift { SHIFT_MASK } else { 0 };
    keyboard.with_xkb_state(data, |mut xkb| xkb.set_modifier_mask(stroke, 0, 0, group));
    for key_state in [KeyState::Pressed, KeyState::Released] {
        let serial = SERIAL_COUNTER.next_serial();
        keyboard.input::<(), _>(data, Keycode::new(code + 8), key_state, serial, InputTime::now(), |_, _, _| {
            FilterResult::Forward
        });
    }
    keyboard.with_xkb_state(data, |mut xkb| xkb.set_modifier_mask(held.depressed, held.latched, held.locked, group));
}

/// The evdev code that types a character the US layout has no key for: the ISO keyboard's extra key (`KEY_102ND`, xkb
/// `<LSGT>`), an ordinary printable key, so the browser treats it as typing rather than as a special key.
const SPARE_KEY: u32 = keys::KEY_102ND as u32;

/// Types one character without a key of its own (`ç`, `ã`, `€`, ...) with the spare key, switching first to a keymap
/// whose spare key produces it unless the keyboard already has that one. Every other key types as in the base keymap,
/// so the switch back waits for the end of the text. Returns whether a keymap was compiled for it.
fn type_unicode(state: &mut State, c: char) -> bool {
    let Some(switch) = spare_key(state, c) else { return true };
    // After the switch, which derives the new keymap's modifiers from the keys held: a held Control would make the
    // character a shortcut.
    if let Some(keyboard) = state.seat.get_keyboard() {
        tap_alone(&keyboard, state, SPARE_KEY, false);
    }
    switch
}

/// Has the spare key produce `c`: whether a keymap was compiled for it, or none when the key cannot.
fn spare_key(state: &mut State, c: char) -> Option<bool> {
    if state.typing.spare == Some(c) {
        return Some(false);
    }
    let keyboard = state.seat.get_keyboard()?;
    let keymap = keymap_with(&state.chars.keymap, c)?;
    if keyboard.set_keymap_from_string(state, keymap).is_err() {
        tracing::warn!("a character could not be given a key; it was not typed");
        return None;
    }
    state.typing.spare = Some(c);
    Some(true)
}

/// The base keymap with the spare key producing `c`.
pub fn keymap_with(base: &str, c: char) -> Option<String> {
    if c.is_control() {
        return None;
    }
    let symbols = base.find("xkb_symbols")?;
    let end = symbols + base[symbols..].find("\n};")?;
    let line = format!("\n\tkey <LSGT> {{ [ U{:04X} ] }};", c as u32);
    Some(format!("{}{line}{}", &base[..end], &base[end..]))
}

#[cfg(test)]
mod tests {
    use super::{LINE_BUDGET, MAX_STALL, TYPING_BUDGET, asks_the_page, may_wait};
    use display_protocol::{KeyKind, Message, PointerKind, keys};
    use std::time::Duration;

    /// Only what can ask the page for something counts as the person's first action: a modifier or a lock key alone,
    /// a release, a move or a wheel never do.
    #[test]
    fn only_a_press_that_can_ask_the_page_counts_as_an_action() {
        let key = |kind, code| Message::Key { lease_epoch: 1, kind, code, text: String::new() };
        let pointer = |kind| Message::Pointer { lease_epoch: 1, kind, button: 0, x: 1, y: 1 };
        assert!(asks_the_page(&key(KeyKind::Down, keys::ENTER)));
        assert!(asks_the_page(&pointer(PointerKind::Down)));
        assert!(asks_the_page(&Message::Clipboard { lease_epoch: 1, text: "a".into() }));
        for code in keys::MODIFIERS.into_iter().chain(keys::LOCKS) {
            assert!(!asks_the_page(&key(KeyKind::Down, code)), "{code} alone");
        }
        assert!(!asks_the_page(&key(KeyKind::Up, keys::ENTER)));
        assert!(!asks_the_page(&pointer(PointerKind::Move)));
        assert!(!asks_the_page(&Message::Wheel { lease_epoch: 1, x: 1, y: 1, dx: 0, dy: 1 }));
    }

    #[test]
    fn an_agent_s_text_waits_for_a_window_that_reads_slowly_by_the_clock_and_never_past_its_line_s_time() {
        let ms = Duration::from_millis;
        // A window that keeps reading is waited for well past two seconds in all, while the line has time left.
        assert!(may_wait(ms(400), ms(3000), Some(ms(3900))));
        // Whatever the text was (its typing may have taken most of the time): the line's own clock ends the wait.
        assert!(!may_wait(ms(10), Duration::ZERO, Some(TYPING_BUDGET)));
        assert!(may_wait(ms(10), Duration::ZERO, Some(TYPING_BUDGET - ms(1))));
        // One that read nothing for the whole stall is waited for no more, however much time the line has.
        assert!(!may_wait(MAX_STALL, Duration::ZERO, Some(MAX_STALL)));
        // Text that is no agent's line keeps the two seconds in all it always had.
        assert!(may_wait(ms(500), ms(1400), None));
        assert!(!may_wait(ms(500), ms(1500), None));
        // The answer still has room after the last wait, within what the driver waits.
        assert!(TYPING_BUDGET < LINE_BUDGET && crate::pace::TEXT_BUDGET + LINE_BUDGET < Duration::from_secs(18));
    }

    use smithay::backend::input::{InputTime, KeyState};
    use smithay::input::keyboard::{FilterResult, KeyboardTarget, Keycode, KeysymHandle, ModifiersState, xkb};
    use smithay::input::pointer::{self, AxisFrame, ButtonEvent, MotionEvent, PointerTarget, RelativeMotionEvent};
    use smithay::input::touch::{self, FrameMarker, TouchTarget};
    use smithay::input::{Seat, SeatHandler, SeatState};
    use smithay::utils::{IsAlive, SERIAL_COUNTER, Serial};

    /// What the focused client was sent: a key with the character the seat resolved it to, or modifiers (Shift,
    /// Control).
    #[derive(Debug, PartialEq)]
    enum Sent {
        Key(char, KeyState),
        Modifiers(bool, bool),
    }

    struct Seated {
        seat_state: SeatState<Seated>,
        sent: Vec<Sent>,
    }

    /// The focused client, recording what it is sent.
    #[derive(Debug, Clone, PartialEq)]
    struct Client;

    impl IsAlive for Client {
        fn alive(&self) -> bool {
            true
        }
    }

    impl KeyboardTarget<Seated> for Client {
        fn enter(&self, _: &Seat<Seated>, _: &mut Seated, _: Vec<KeysymHandle<'_>>, _: Serial) {}
        fn leave(&self, _: &Seat<Seated>, _: &mut Seated, _: Serial) {}
        fn key(
            &self,
            _: &Seat<Seated>,
            data: &mut Seated,
            key: KeysymHandle<'_>,
            state: KeyState,
            _: Serial,
            _: InputTime,
        ) {
            let c = key.modified_sym().key_char().unwrap_or('?');
            data.sent.push(Sent::Key(c, state));
        }
        fn modifiers(&self, _: &Seat<Seated>, data: &mut Seated, modifiers: ModifiersState, _: Serial) {
            data.sent.push(Sent::Modifiers(modifiers.shift, modifiers.ctrl));
        }
    }

    impl PointerTarget<Seated> for Client {
        fn enter(&self, _: &Seat<Seated>, _: &mut Seated, _: &MotionEvent) {}
        fn motion(&self, _: &Seat<Seated>, _: &mut Seated, _: &MotionEvent) {}
        fn relative_motion(&self, _: &Seat<Seated>, _: &mut Seated, _: &RelativeMotionEvent) {}
        fn button(&self, _: &Seat<Seated>, _: &mut Seated, _: &ButtonEvent) {}
        fn axis(&self, _: &Seat<Seated>, _: &mut Seated, _: AxisFrame) {}
        fn frame(&self, _: &Seat<Seated>, _: &mut Seated) {}
        fn gesture_swipe_begin(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GestureSwipeBeginEvent) {}
        fn gesture_swipe_update(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GestureSwipeUpdateEvent) {}
        fn gesture_swipe_end(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GestureSwipeEndEvent) {}
        fn gesture_pinch_begin(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GesturePinchBeginEvent) {}
        fn gesture_pinch_update(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GesturePinchUpdateEvent) {}
        fn gesture_pinch_end(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GesturePinchEndEvent) {}
        fn gesture_hold_begin(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GestureHoldBeginEvent) {}
        fn gesture_hold_end(&self, _: &Seat<Seated>, _: &mut Seated, _: &pointer::GestureHoldEndEvent) {}
        fn leave(&self, _: &Seat<Seated>, _: &mut Seated, _: Serial, _: InputTime) {}
    }

    impl TouchTarget<Seated> for Client {
        fn down(&self, _: &Seat<Seated>, _: &mut Seated, _: &touch::DownEvent) {}
        fn up(&self, _: &Seat<Seated>, _: &mut Seated, _: &touch::UpEvent) {}
        fn motion(&self, _: &Seat<Seated>, _: &mut Seated, _: &touch::MotionEvent) {}
        fn frame(&self, _: &Seat<Seated>, _: &mut Seated, _: FrameMarker) {}
        fn cancel(&self, _: &Seat<Seated>, _: &mut Seated, _: FrameMarker) {}
        fn shape(&self, _: &Seat<Seated>, _: &mut Seated, _: &touch::ShapeEvent) {}
        fn orientation(&self, _: &Seat<Seated>, _: &mut Seated, _: &touch::OrientationEvent) {}
        fn last_frame(&self, _: &Seat<Seated>, _: &mut Seated) -> Option<FrameMarker> {
            None
        }
    }

    impl SeatHandler for Seated {
        type KeyboardFocus = Client;
        type PointerFocus = Client;
        type TouchFocus = Client;
        fn seat_state(&mut self) -> &mut SeatState<Seated> {
            &mut self.seat_state
        }
    }

    fn hold(
        keyboard: &smithay::input::keyboard::KeyboardHandle<Seated>,
        data: &mut Seated,
        code: u16,
        state: KeyState,
    ) {
        let serial = SERIAL_COUNTER.next_serial();
        let code = Keycode::new(u32::from(code) + 8);
        keyboard.input::<(), _>(data, code, state, serial, InputTime::now(), |_, _, _| FilterResult::Forward);
    }

    #[test]
    fn text_types_with_only_the_shift_it_needs_and_leaves_held_modifiers_held() {
        use display_protocol::keys;
        let mut data = Seated { seat_state: SeatState::new(), sent: Vec::new() };
        let mut seat = data.seat_state.new_seat("test");
        let keyboard = seat.add_keyboard(Default::default(), 600, 0).unwrap();
        keyboard.set_focus(&mut data, Some(Client), SERIAL_COUNTER.next_serial());
        let table = crate::inject::CharTable::new();
        let typed = |data: &mut Seated, c: u8| {
            data.sent.clear();
            let (code, shift) = table.get(c).unwrap();
            super::tap_alone(&keyboard, data, code, shift);
            std::mem::take(&mut data.sent)
        };
        let (pressed, released) = (KeyState::Pressed, KeyState::Released);

        // Nothing held: a lower-case letter is a bare key, an upper-case one is Shift'ed and Shift goes with it.
        assert_eq!(typed(&mut data, b'a'), [Sent::Key('a', pressed), Sent::Key('a', released)]);
        assert_eq!(
            typed(&mut data, b'A'),
            [
                Sent::Modifiers(true, false),
                Sent::Key('A', pressed),
                Sent::Key('A', released),
                Sent::Modifiers(false, false)
            ]
        );

        // The person holds the Shift that made their AZERTY `7`: the digit is typed without it, and it is held after.
        hold(&keyboard, &mut data, keys::LEFTSHIFT, pressed);
        assert_eq!(
            typed(&mut data, b'7'),
            [
                Sent::Modifiers(false, false),
                Sent::Key('7', pressed),
                Sent::Key('7', released),
                Sent::Modifiers(true, false)
            ]
        );
        assert_eq!(typed(&mut data, b'?'), [Sent::Key('?', pressed), Sent::Key('?', released)]);
        assert!(keyboard.modifier_state().shift, "the person's Shift is still held");
        hold(&keyboard, &mut data, keys::LEFTSHIFT, released);
        assert!(!keyboard.modifier_state().shift, "releasing it leaves no Shift behind");

        // A held Control never reaches the browser with a character.
        hold(&keyboard, &mut data, keys::LEFTCTRL, pressed);
        assert_eq!(
            typed(&mut data, b'@'),
            [
                Sent::Modifiers(true, false),
                Sent::Key('@', pressed),
                Sent::Key('@', released),
                Sent::Modifiers(false, true)
            ]
        );
        hold(&keyboard, &mut data, keys::LEFTCTRL, released);
        assert_eq!(keyboard.modifier_state().serialized.depressed, 0);
    }

    #[test]
    fn the_agent_s_text_goes_on_only_while_its_window_is_shown_and_holds_the_keyboard() {
        // Its toplevel shown, and the keyboard its client's (a popup of it holding the keyboard too).
        assert!(super::kept((&"browser", &1), Some(&"browser"), Some(&1)));
        // Another window shown, the keyboard another client's, or nobody's: the rest of the text is dropped.
        assert!(!super::kept((&"browser", &1), Some(&"other"), Some(&1)));
        assert!(!super::kept((&"browser", &1), Some(&"browser"), Some(&2)));
        assert!(!super::kept((&"browser", &1), Some(&"browser"), None));
        assert!(!super::kept((&"browser", &1), None, Some(&1)));
    }

    #[test]
    fn a_spare_key_types_characters_the_layout_lacks() {
        let base = crate::inject::CharTable::new().keymap;
        assert!(base.contains("<LSGT>"), "the evdev keycodes name the ISO extra key");
        let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        for c in ['ç', 'ã', 'é', '€', '中'] {
            let text = super::keymap_with(&base, c).unwrap();
            let keymap =
                xkb::Keymap::new_from_string(&context, text, xkb::KEYMAP_FORMAT_TEXT_V1, xkb::KEYMAP_COMPILE_NO_FLAGS)
                    .expect("the extended keymap compiles");
            let syms = keymap.key_get_syms_by_level((super::SPARE_KEY + 8).into(), 0, 0);
            assert_eq!(syms.len(), 1);
            assert_eq!(xkb::keysym_to_utf32(syms[0]), c as u32);
        }
        assert!(super::keymap_with(&base, '\u{7}').is_none());
        // Text keeps a switched keymap until its end, so no character the base keymap types may need the spare key.
        let table = crate::inject::CharTable::new();
        assert!((0..128u8).all(|c| table.get(c).is_none_or(|(code, _)| code != super::SPARE_KEY)));
    }
}
