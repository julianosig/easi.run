//! A person's rhythm for the agent's input on the display's injection lines.
//!
//! A page sees every event and when it came. Applied as they arrive, the agent's lines put the pointer on its target in
//! one jump, press and release a button within a millisecond, and type a text in a few: what bot detectors look for.
//! Here the pointer travels to its target along a slightly curved, eased path, rests on it, a button and a key stay
//! down for a moment, a wheel turns in notches some tens of milliseconds apart, and a short text is typed at a typist's
//! uneven pace, with a real Shift around what needs it. A line is answered once its gesture is done, as it always was
//! once its effect was in, and every gesture has a bound, well inside what the driver waits for a line's answer.
//!
//! Only the agent's lines are paced: a person's own input comes with its own rhythm.

use std::collections::VecDeque;
use std::hash::{BuildHasher, Hasher};
use std::time::{Duration, Instant};

use calloop::timer::{TimeoutAction, Timer};
use display_protocol::keys;
use wayland_server::Resource;
use wayland_server::protocol::wl_surface::WlSurface;

use crate::input;
use crate::state::{Data, State};

/// The longest a text is typed key by key, whatever its length: past it, what is left goes in at once.
pub const TEXT_BUDGET: Duration = Duration::from_secs(12);
/// The most characters typed key by key; within [`TEXT_BUDGET`], more would each take less than a fast typist's
/// twentieth of a second by far, so a longer text goes in at once.
pub const TEXT_MAX: usize = 600;
/// A typist's average time for a character here, and for Shift around one, which a longer text's budget scales down.
const TYPIST_MS: f64 = 125.0;
const SHIFT_MS: f64 = 62.0;
/// How much of [`TEXT_BUDGET`] a longer text's rhythm is made for: the rest is for the timers between its keys.
const TYPIST_SHARE: f64 = 0.9;
/// The longest a scroll's notches take, however many: past it, the rest turn at once.
const WHEEL_BUDGET: Duration = Duration::from_secs(3);
/// Notches closer than this are one scroll, which [`WHEEL_BUDGET`] holds: the driver sends each on a line of its own.
const WHEEL_REST: Duration = Duration::from_millis(500);
/// How long the launcher has to say whether a click would land on its element (it takes some milliseconds).
const AIM_WAIT: Duration = Duration::from_millis(500);
/// The version of `easi_files_v1` a launcher that says so speaks.
const AIM_SINCE: u32 = 7;
/// How long the agent's lines are refused after a `z`: past the next one, which the admin sends every half second while
/// the call it stops goes on.
const STOPPED: Duration = Duration::from_secs(1);
/// What a click on an element is refused with, nothing pressed, when the element is not proven on top there: the
/// driver then clicks it by its accessibility instead.
const NOT_ON_TOP: &str = "element-not-on-top";

/// A small generator seeded from the process's own randomness: a rhythm needs no more than unpredictability.
pub struct Dice(u64);

impl Dice {
    pub fn new() -> Dice {
        Dice(std::collections::hash_map::RandomState::new().build_hasher().finish())
    }

    /// splitmix64.
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Uniform in `[low, high]` milliseconds.
    fn millis(&mut self, low: u64, high: u64) -> Duration {
        Duration::from_millis(low + self.next() % (high - low + 1))
    }

    fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
}

/// One thing the agent's hand does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Move(f64, f64),
    /// Asks whether the element with this frame, in the window's pixels, is on top at its centre: the rest goes on
    /// only once the page shown says so (see [`aimed`]).
    Aim(Frame),
    Press(u32, Onto),
    Release(u32),
    Notch(f64, f64, Onto),
    Key(u32, bool),
}

/// An element's frame: its centre (x, y) and its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// What must be under the pointer for a press or a notch to go, asked again right before it: the scene may have changed
/// since the gesture began.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Onto {
    /// Whatever is there, if anything is.
    Surface,
    /// The window the line named, still the one shown, whatever holds the pointer.
    Kept,
    /// That window, with the pointer free (see `inject::aimed`).
    Shown,
    /// That window's own surface, not a popup or a bubble of the browser's over it (a surface of its own, which takes
    /// input, as no part of the page does): the page that says an element is on top knows nothing of what its fields'
    /// suggestions cover.
    Page,
    /// Nothing asked: the line before it put the pointer there.
    Anything,
}

/// A gesture: what the hand does, each after a pause.
pub type Gesture = Vec<(Duration, Act)>;

/// When the agent's pointer and wheel last did what the next gesture's pauses count from.
#[derive(Default)]
pub struct Hand {
    arrived: Option<Instant>,
    pressed: Option<Instant>,
    released: Option<Instant>,
    /// When the scroll under way began, and its last notch.
    wheel: Option<(Instant, Instant)>,
    /// How many times the launcher was asked whether a click would land on its element.
    aims: u32,
    /// The toplevel shown when the line under way was aimed (see [`Onto::Shown`]), or its first key went.
    pub target: Option<WlSurface>,
    /// When a person asked for control of what the agent was doing.
    stopped: Option<Instant>,
}

impl Hand {
    /// Nothing more of the agent's call goes: a gesture cut short is not the last of its lines (the driver sends a
    /// click's press after its move, whatever became of that).
    pub fn stop(&mut self) {
        self.stopped = Some(Instant::now());
    }

    /// The change of control the stop was for has come.
    pub fn resume(&mut self) {
        self.stopped = None;
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.is_some_and(|at| at.elapsed() < STOPPED)
    }
}

/// What is left of `pause` since `at`: none of it when that never was.
fn left(pause: Duration, at: Option<Instant>) -> Duration {
    at.map_or(Duration::ZERO, |at| pause.saturating_sub(at.elapsed()))
}

/// A pointer's way from `from` to `to`: a quadratic curve bent to one side by up to a sixth of the distance.
struct Path {
    from: (f64, f64),
    control: (f64, f64),
    to: (f64, f64),
}

impl Path {
    fn new(from: (f64, f64), to: (f64, f64), dice: &mut Dice) -> Path {
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let distance = dx.hypot(dy).max(f64::EPSILON);
        let bend = (dice.unit() - 0.5) / 3.0 * distance.min(480.0);
        let (nx, ny) = (-dy / distance, dx / distance);
        Path { from, control: (from.0 + dx / 2.0 + nx * bend, from.1 + dy / 2.0 + ny * bend), to }
    }

    /// Where the pointer is `t` of the way (0 to 1), eased in and out: `to` itself at the end, elsewhere off by under a
    /// pixel.
    fn at(&self, t: f64, dice: &mut Dice) -> (f64, f64) {
        if t >= 1.0 {
            return self.to;
        }
        let t = t * t * (3.0 - 2.0 * t);
        let u = 1.0 - t;
        let on = |from: f64, control: f64, to: f64| u * u * from + 2.0 * u * t * control + t * t * to;
        let mut off = |v: f64| v + dice.unit() - 0.5;
        (off(on(self.from.0, self.control.0, self.to.0)), off(on(self.from.1, self.control.1, self.to.1)))
    }
}

/// The moves from `from` to `to`: a mouse's 60 to 125 reports a second over 120 to 650 ms, by the distance.
fn way(from: (f64, f64), to: (f64, f64), dice: &mut Dice) -> Gesture {
    let distance = (to.0 - from.0).hypot(to.1 - from.1);
    if distance < 1.0 {
        return vec![(Duration::ZERO, Act::Move(to.0, to.1))];
    }
    let total = Duration::from_secs_f64((120.0 + distance * 0.5).min(650.0) / 1000.0);
    let path = Path::new(from, to, dice);
    let (mut moves, mut gone) = (Vec::new(), Duration::ZERO);
    while gone < total {
        let pause = dice.millis(8, 16);
        gone += pause;
        let (x, y) = path.at(gone.as_secs_f64() / total.as_secs_f64(), dice);
        moves.push((pause, Act::Move(x, y)));
    }
    moves
}

/// The pointer's way to the output point (x, y), from where it is: none when it is there already, and one move while a
/// button or another grab holds it (a drag's own moves, which its driver spreads).
pub fn travel(state: &State, x: f64, y: f64, dice: &mut Dice) -> Gesture {
    let (x, y) = input::clamp_to_output(state, x, y);
    let Some(pointer) = state.seat.get_pointer() else { return Vec::new() };
    let at = pointer.current_location();
    if !state.buttons.is_empty() || pointer.is_grabbed() {
        return vec![(Duration::ZERO, Act::Move(x, y))];
    }
    if (at.x, at.y) == (x, y) {
        return Vec::new();
    }
    way((at.x, at.y), (x, y), dice)
}

/// `way` there, and `count` clicks of `button` (once for none) onto `onto`: the pointer rests on what it clicks, the
/// button stays down for a moment, and a double click's second press follows its first as a person's does. Only the
/// first asks what is there, so a click refused pressed nothing, and one begun ends where the pointer is.
pub fn clicks(state: &State, way: Gesture, count: u32, button: u32, onto: Onto, dice: &mut Dice) -> Gesture {
    let mut gesture = way;
    for n in 0..count.max(1) {
        let (before, onto) = match n {
            0 => (rest(state, !gesture.is_empty(), dice), onto),
            _ => (dice.millis(70, 140), Onto::Anything),
        };
        gesture.push((before, Act::Press(button, onto)));
        gesture.push((dice.millis(55, 125), Act::Release(button)));
    }
    gesture
}

/// `way` there, and `count` clicks of `button` on the element with that `frame`: the page is asked whether it is on top
/// once the pointer has rested there, which may itself bring something up, and the press follows its answer at once.
pub fn element_clicks(state: &State, way: Gesture, frame: Frame, count: u32, button: u32, dice: &mut Dice) -> Gesture {
    let there = way.len();
    let mut gesture = clicks(state, way, count, button, Onto::Page, dice);
    let rest = std::mem::take(&mut gesture[there].0);
    gesture.insert(there, (rest, Act::Aim(frame)));
    gesture
}

/// How long the pointer still rests before it presses: since it arrived (the whole of it when it is yet to), and since
/// its last release.
pub fn rest(state: &State, travels: bool, dice: &mut Dice) -> Duration {
    let dwell = dice.millis(90, 220);
    let dwell = if travels { dwell } else { left(dwell, state.hand.arrived) };
    dwell.max(left(dice.millis(70, 140), state.hand.released))
}

/// How long a button pressed on an earlier line still stays down before its release.
pub fn hold(state: &State, dice: &mut Dice) -> Duration {
    left(dice.millis(55, 125), state.hand.pressed)
}

/// `way` there, and `count` notches of the wheel onto `onto`.
pub fn notches(state: &State, way: Gesture, count: u32, (dx, dy): (f64, f64), onto: Onto, dice: &mut Dice) -> Gesture {
    let mut gesture = way;
    // The scroll this goes on with, if any: how long it has taken, and what is left of the pause after its last notch.
    let going = state.hand.wheel.filter(|(_, last)| last.elapsed() < WHEEL_REST && gesture.is_empty());
    let mut taken = going.map_or(Duration::ZERO, |(began, _)| began.elapsed());
    let mut pause = match going {
        Some((_, last)) => left(dice.millis(25, 70), Some(last)),
        None if gesture.is_empty() => left(dice.millis(40, 120), state.hand.arrived),
        None => dice.millis(40, 120),
    };
    for _ in 0..count {
        if taken >= WHEEL_BUDGET {
            pause = Duration::ZERO;
        }
        taken += pause;
        gesture.push((pause, Act::Notch(dx, dy, onto)));
        pause = dice.millis(25, 70);
    }
    gesture
}

/// `code` pressed and let go, with `modifiers` held around it.
pub fn chord(modifiers: &[u32], code: u32, dice: &mut Dice) -> Gesture {
    let mut gesture = Vec::new();
    let mut pause = Duration::ZERO;
    for &modifier in modifiers {
        gesture.push((pause, Act::Key(modifier, true)));
        pause = dice.millis(20, 60);
    }
    gesture.push((pause, Act::Key(code, true)));
    gesture.push((dice.millis(40, 95), Act::Key(code, false)));
    for &modifier in modifiers.iter().rev() {
        gesture.push((dice.millis(10, 40), Act::Key(modifier, false)));
    }
    gesture
}

/// Plays `gesture`: what needs no pause now, and the rest on a timer, which what waits for typed text then waits for
/// too (see `input::typing`). An error is why it stopped at once, the rest of it not done.
pub fn play(state: &mut State, gesture: Gesture) -> Result<(), &'static str> {
    debug_assert!(state.typing.acts.is_empty(), "each line waits for the one before it");
    state.typing.acts = gesture.into();
    let Some(pause) = due(state)? else { return Ok(()) };
    let timer = state.handle.insert_source(Timer::from_duration(pause), |_, _, data: &mut Data| {
        let state = &mut data.state;
        let due = match state.typing.aiming.take() {
            Some(_) => {
                state.typing.acts.clear();
                Err(NOT_ON_TOP)
            }
            None => due(state),
        };
        let done = match due {
            Ok(Some(pause)) => return TimeoutAction::ToDuration(pause),
            Ok(None) => Ok(()),
            Err(why) => Err(why),
        };
        state.typing.playing = None;
        input::played(state, done);
        TimeoutAction::Drop
    });
    match timer {
        Ok(timer) => state.typing.playing = Some(timer),
        Err(e) => {
            // Without a timer there is no rhythm, but the input still goes whole.
            tracing::error!(%e, "no timer for the agent's gesture; it goes at once");
            state.typing.acts.iter_mut().for_each(|(pause, _)| *pause = Duration::ZERO);
            due(state)?;
        }
    }
    Ok(())
}

/// Does what is due, and says how long the next act still waits, or none once all are done. One that cannot go ends
/// the gesture, with a button it holds let go.
fn due(state: &mut State) -> Result<Option<Duration>, &'static str> {
    while let Some((pause, act)) = state.typing.acts.front_mut() {
        if !pause.is_zero() {
            return Ok(Some(std::mem::take(pause)));
        }
        let act = *act;
        state.typing.acts.pop_front();
        if let Err(why) = perform(state, act) {
            state.typing.acts.clear();
            return Err(why);
        }
        if state.typing.aiming.is_some() {
            return Ok(Some(AIM_WAIT));
        }
    }
    Ok(None)
}

/// The launcher's answer `serial` to whether the click under way lands on its element: the click goes on, or ends
/// with nothing pressed.
pub fn aimed(state: &mut State, serial: u32, hit: bool) {
    if state.typing.aiming != Some(serial) {
        return;
    }
    state.typing.aiming = None;
    if let Some(timer) = state.typing.playing.take() {
        state.handle.remove(timer);
    }
    let rest = std::mem::take(&mut state.typing.acts);
    let done = if hit { play(state, rest.into()) } else { Err(NOT_ON_TOP) };
    if state.typing.acts.is_empty() {
        input::played(state, done);
    }
}

fn perform(state: &mut State, act: Act) -> Result<(), &'static str> {
    let now = Some(Instant::now());
    match act {
        Act::Move(x, y) => {
            input::pointer_move(state, x, y);
            state.hand.arrived = now;
        }
        Act::Aim(Frame { x, y, width, height }) => {
            let launcher = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= AIM_SINCE);
            let launcher = launcher.ok_or(NOT_ON_TOP)?;
            state.hand.aims = state.hand.aims.wrapping_add(1);
            launcher.aim(state.hand.aims, x, y, width, height);
            state.typing.aiming = Some(state.hand.aims);
        }
        Act::Press(button, onto) => {
            onto.there(state)?;
            input::pointer_button(state, button, true);
            state.hand.pressed = now;
        }
        Act::Release(button) => {
            input::pointer_button(state, button, false);
            state.hand.released = now;
        }
        Act::Notch(dx, dy, onto) => {
            onto.there(state)?;
            input::pointer_notch(state, dx, dy);
            let now = Instant::now();
            let began = state.hand.wheel.filter(|(_, last)| now.duration_since(*last) < WHEEL_REST);
            state.hand.wheel = Some((began.map_or(now, |(began, _)| began), now));
        }
        // Another window came up since the line began: the rest of it is not for that one.
        Act::Key(_, true) if state.typing.cut || crate::inject::shown(state) != state.hand.target => {
            return Err("target-changed");
        }
        Act::Key(code, pressed) => input::key(state, code, pressed),
    }
    Ok(())
}

impl Onto {
    fn there(self, state: &State) -> Result<(), &'static str> {
        let Some(at) = state.seat.get_pointer().map(|pointer| pointer.current_location()) else { return Ok(()) };
        let under = input::surface_under(state, at.x, at.y).map(|(surface, _)| surface);
        match self {
            Onto::Anything => Ok(()),
            Onto::Surface if under.is_none() => Err("no-surface-at-point"),
            Onto::Surface => Ok(()),
            _ if crate::inject::shown(state) != state.hand.target => Err("target-changed"),
            Onto::Kept => Ok(()),
            Onto::Shown => crate::inject::aimed(state, at.x, at.y),
            Onto::Page => {
                crate::inject::aimed(state, at.x, at.y)?;
                if under == state.hand.target { Ok(()) } else { Err(NOT_ON_TOP) }
            }
        }
    }
}

/// One key event of a text typed key by key, and the pause before it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Beat {
    Shift(bool),
    Down,
    Up,
}

/// The rhythm of a text typed key by key.
pub struct Typist {
    dice: Dice,
    /// When it has taken its time ([`TEXT_BUDGET`]): what is left then goes in at once.
    until: Instant,
    /// What the rhythm may still take, and what the rest of the text takes on average, in milliseconds: a key's pauses
    /// are scaled by the one over the other, so what chance added before it is made up for.
    allowed: f64,
    takes: f64,
    /// The key typed last, if any.
    last: Option<u32>,
}

impl Typist {
    /// Who types a text of `strokes` characters, `shifted` of them with Shift; nobody does one past [`TEXT_MAX`], nor
    /// none.
    pub fn of(strokes: usize, shifted: usize) -> Option<Typist> {
        if !(1..=TEXT_MAX).contains(&strokes) {
            return None;
        }
        let takes = strokes as f64 * TYPIST_MS + shifted as f64 * SHIFT_MS;
        let allowed = TEXT_BUDGET.as_millis() as f64 * TYPIST_SHARE;
        Some(Typist { dice: Dice::new(), until: Instant::now() + TEXT_BUDGET, allowed, takes, last: None })
    }

    pub fn late(&self) -> bool {
        Instant::now() >= self.until
    }

    /// The events of the next key, `code`, with Shift around it when it needs one: the gap since the key before it
    /// (longer after a word or a sentence, and before Enter, and now and then much longer), and how long it is held.
    pub fn strike(&mut self, code: u32, shift: bool) -> VecDeque<(Duration, Beat)> {
        /// The keys of `;`, `,` and `.` (evdev's numbers).
        const AFTER_A_CLAUSE: [u32; 3] = [39, 51, 52];
        let dice = &mut self.dice;
        let mut gap = Duration::ZERO;
        if let Some(last) = self.last.replace(code) {
            gap = dice.millis(25, 85);
            if last == u32::from(keys::SPACE) && dice.chance(0.35) {
                gap += dice.millis(40, 140);
            }
            if (AFTER_A_CLAUSE.contains(&last) && dice.chance(0.5)) || code == u32::from(keys::ENTER) {
                gap += dice.millis(60, 200);
            }
            if dice.chance(0.03) {
                gap += dice.millis(150, 400);
            }
        }
        let held = dice.millis(35, 75);
        let mut beats = VecDeque::new();
        if shift {
            beats.push_back((gap, Beat::Shift(true)));
            gap = dice.millis(20, 55);
        }
        beats.push_back((gap, Beat::Down));
        beats.push_back((held, Beat::Up));
        if shift {
            beats.push_back((dice.millis(10, 40), Beat::Shift(false)));
        }
        let scale = (self.allowed / self.takes).clamp(0.05, 1.0);
        self.takes = (self.takes - TYPIST_MS - if shift { SHIFT_MS } else { 0.0 }).max(TYPIST_MS);
        for (pause, _) in &mut beats {
            *pause = pause.mul_f64(scale);
            self.allowed -= pause.as_secs_f64() * 1000.0;
        }
        beats
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONGEST_WAY: Duration = Duration::from_millis(666);

    fn lasts(gesture: &Gesture) -> Duration {
        gesture.iter().map(|(pause, _)| *pause).sum()
    }

    #[test]
    fn a_way_ends_on_its_target_and_takes_a_person_s_time() {
        let mut dice = Dice::new();
        for to in [(3.0, 4.0), (640.0, 400.0), (1919.0, 1079.0), (0.5, 700.25)] {
            let way = way((100.0, 100.0), to, &mut dice);
            assert_eq!(way.last().map(|(_, act)| *act), Some(Act::Move(to.0, to.1)));
            let took = lasts(&way);
            assert!((Duration::from_millis(120)..LONGEST_WAY).contains(&took), "{took:?} to {to:?}");
            assert!(way.len() >= 8, "{} moves to {to:?}", way.len());
            assert!(way.iter().all(|(pause, _)| (8..=16).contains(&pause.as_millis())));
            // It strays from the straight line by its bend at most.
            for (_, act) in &way {
                let Act::Move(x, y) = *act else { panic!("{act:?} on the way") };
                let (dx, dy) = (to.0 - 100.0, to.1 - 100.0);
                let off = ((x - 100.0) * dy - (y - 100.0) * dx).abs() / f64::hypot(dx, dy);
                assert!(off <= 80.0 / 2.0 + 1.0, "{off} pixels off the line to {to:?}");
            }
        }
        // Where it already is, within the pixel.
        assert_eq!(way((5.0, 5.0), (5.4, 5.0), &mut dice), [(Duration::ZERO, Act::Move(5.4, 5.0))]);
    }

    #[test]
    fn a_shortcut_holds_its_modifiers_around_its_key() {
        let mut dice = Dice::new();
        let gesture = chord(&[29, 42], 20, &mut dice);
        let acts: Vec<Act> = gesture.iter().map(|(_, act)| *act).collect();
        let key = |code, pressed| Act::Key(code, pressed);
        assert_eq!(acts, [key(29, true), key(42, true), key(20, true), key(20, false), key(42, false), key(29, false)]);
        // The first key goes with the line that asked for it.
        assert_eq!(gesture[0].0, Duration::ZERO);
        assert!(gesture[1..].iter().all(|(pause, _)| !pause.is_zero()));
    }

    #[test]
    fn a_text_is_typed_key_by_key_within_its_budget_and_a_long_one_by_nobody() {
        assert!(Typist::of(0, 0).is_none());
        assert!(Typist::of(TEXT_MAX + 1, 0).is_none());
        // A capital every ten characters, and nothing but capitals.
        for (strokes, every) in [(1, 10), (12, 10), (96, 10), (280, 10), (TEXT_MAX, 10), (TEXT_MAX, 1)] {
            let mut typist = Typist::of(strokes, strokes.div_ceil(every)).expect("a typist");
            let mut took = Duration::ZERO;
            for n in 0..strokes {
                let shift = n % every == 0;
                // Commas alone, which lengthen the gap after them more often than not.
                let beats = typist.strike(51, shift);
                assert_eq!(beats.iter().filter(|(_, beat)| *beat == Beat::Down).count(), 1);
                assert_eq!(beats.len(), if shift { 4 } else { 2 });
                took += beats.iter().map(|(pause, _)| *pause).sum::<Duration>();
            }
            // Past the budget, what is left would go in at once, with no real Shift (see `late`).
            assert!(took < TEXT_BUDGET.mul_f64(0.95), "{strokes} characters took {took:?}");
            assert!(took > Duration::from_millis(15) * strokes as u32, "{strokes} characters took {took:?}");
        }
        // The first key comes with no gap before it.
        assert_eq!(Typist::of(3, 0).expect("a typist").strike(30, false)[0].0, Duration::ZERO);
    }
}
