//! A replay as still pictures, for a program that checks what an agent did without playing the replay (`GET
//! /api/sessions/{id}/replay/frames`): the screen as it stood at instants a range and a rate name, each a JPEG with the
//! agent's arrow where the agent last acted, as the replay draws it.
//!
//! The instants are `from + floor(n * 1000 / fps)`, before `to`. Each shows the last picture recorded at or before it,
//! decoded (`av1`) from the last whole picture before it: one pass over the segments, from the last segment with a whole
//! picture before the range, where a unit is decoded only when an instant needs it and a whole picture after it does
//! not (a still screen's stretch, or one that a later whole picture starts over, costs no decoding). An instant with
//! nothing recorded (before the recording, after its end, in one of its gaps: control was a person's, or the recorder
//! had lost the display) gets no picture, and the answer lists the stretch. While the session runs, what was recorded
//! after its last sealed segment is not read yet: `available_until` says up to when the answer can tell.
//!
//! Bounded for the whole admin: [`AT_ONCE`] at a time, each answering within [`DEADLINE`] with at most [`MAX_FRAMES`]
//! pictures and [`MAX_BYTES`]; an answer cut short says, in `next_at`, the first instant it did not answer.

use std::collections::HashMap;
use std::time::Instant;

use base64::Engine;
use display_protocol::{Direction, Message};
use serde_json::{Value, json};

use crate::replay::{GAP, MESSAGE, PLACE, POINTER, Segment};

/// How long one answer may take, decoding included: what is not answered by then is left to `next_at`.
pub const DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);
/// Answers being made at once, for the whole admin; one more is refused, to try again.
const AT_ONCE: usize = 2;
pub static TURN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(AT_ONCE);
/// The longest range one call may name, in milliseconds.
const MAX_SPAN: u64 = 10 * 60 * 1000;
/// Pictures a second, at least and at most, and the most decimals a rate is given with.
const MIN_FPS: &str = "0.1";
const MAX_FPS: &str = "5";
const FPS_DECIMALS: usize = 6;
/// Pictures in one answer.
pub const MAX_FRAMES: usize = 30;
/// The answer's size, about: its pictures in base64 and what says where each is.
pub const MAX_BYTES: usize = 8 * 1024 * 1024;
/// Undecoded units held at most, in bytes, before they are decoded anyway, so a long stretch between instants with no
/// whole picture in it does not hold all its video.
const MAX_PENDING: usize = 16 * 1024 * 1024;
/// The widest picture given; a recording at a larger size is shrunk to it.
pub const MAX_WIDTH: usize = 1280;
/// The JPEGs' quality.
const QUALITY: u8 = 70;

/// The range and the rate asked for.
#[derive(Clone, Debug, PartialEq)]
pub struct Asked {
    pub from: u64,
    pub to: u64,
    /// Pictures a second, exactly: `per` over `seconds`, as the decimal it was given as.
    pub per: u64,
    pub seconds: u64,
}

impl Asked {
    /// `from`, `to` (Unix milliseconds) and `fps` from a query, or why they cannot be taken.
    pub fn parse(query: &HashMap<String, String>) -> Result<Asked, String> {
        let number = |name: &str| query.get(name).ok_or_else(|| format!("{name} is missing"));
        let ms =
            |name: &str| number(name)?.parse::<u64>().map_err(|_| format!("{name} is not a time in Unix milliseconds"));
        let (from, to) = (ms("from")?, ms("to")?);
        let (per, seconds) = decimal(number("fps")?).ok_or_else(|| "fps is not a number".to_owned())?;
        if from >= to {
            return Err("from comes before to".into());
        }
        if to - from > MAX_SPAN {
            return Err(format!("a range is at most {} minutes", MAX_SPAN / 60_000));
        }
        let at_least =
            |(a, b): (u64, u64), (c, d): (u64, u64)| u128::from(a) * u128::from(d) >= u128::from(c) * u128::from(b);
        let (min, max) = (decimal(MIN_FPS).expect("a rate"), decimal(MAX_FPS).expect("a rate"));
        if !at_least((per, seconds), min) || !at_least(max, (per, seconds)) {
            return Err(format!("fps is from {MIN_FPS} to {MAX_FPS}"));
        }
        Ok(Asked { from, to, per, seconds })
    }

    /// The instants asked for, in order: `from + floor(n * 1000 / fps)`, in whole numbers, so that no rounding moves one.
    pub fn instants(&self) -> Vec<u64> {
        (0u128..)
            .map(|n| n * 1000 * u128::from(self.seconds) / u128::from(self.per))
            .map_while(|offset| self.from.checked_add(u64::try_from(offset).ok()?))
            .take_while(|at| *at < self.to)
            .collect()
    }
}

/// A rate written as a decimal (`2`, `0.5`, `1.25`, at most [`FPS_DECIMALS`] decimals) as a fraction, its numerator and
/// its denominator; none for anything else.
fn decimal(text: &str) -> Option<(u64, u64)> {
    let (whole, part) = text.split_once('.').unwrap_or((text, ""));
    let digits = |s: &str| s.bytes().all(|b| b.is_ascii_digit());
    if whole.is_empty() || whole.len() > 6 || !digits(whole) || !digits(part) || part.len() > FPS_DECIMALS {
        return None;
    }
    if text.contains('.') && part.is_empty() {
        return None;
    }
    let seconds = 10u64.pow(part.len() as u32);
    let per = whole.parse::<u64>().ok()? * seconds + if part.is_empty() { 0 } else { part.parse::<u64>().ok()? };
    (per > 0).then_some((per, seconds))
}

/// What the answer is read from: a session's recording (see `replay`), or a stand-in in tests.
pub trait Source {
    /// When the recording started, in Unix milliseconds: its records' times count from it.
    fn started(&self) -> u64;
    /// Its segments, in order.
    fn segments(&self) -> Vec<Segment>;
    /// A segment's records, if it is still there.
    fn records(&self, n: u32) -> Option<Vec<u8>>;
    /// Whether it still records: what came after its last segment is not sealed yet.
    fn live(&self) -> bool;
}

impl Source for crate::replay::Recording {
    fn started(&self) -> u64 {
        self.started
    }
    fn segments(&self) -> Vec<Segment> {
        crate::replay::Recording::segments(self)
    }
    fn records(&self, n: u32) -> Option<Vec<u8>> {
        self.segment(n)
    }
    fn live(&self) -> bool {
        self.recording_now()
    }
}

/// What turns the video into pictures: the AV1 decoder in service, a stand-in in tests.
pub trait Pictures {
    type Picture;
    /// Starts afresh: the next unit given is a whole picture.
    fn reset(&mut self);
    /// Decodes one unit: the picture it shows, if one came out.
    fn decode(&mut self, unit: &[u8]) -> Result<Option<Self::Picture>, ()>;
    /// The picture as a JPEG, with the agent's arrow at `pointer` (in the screen's pixels, the screen `screen` wide
    /// and high), if it can be made.
    fn jpeg(&self, picture: &Self::Picture, screen: (u16, u16), pointer: Option<(u16, u16)>) -> Option<Vec<u8>>;
}

/// The answer to `asked` from `source`, made by `deadline` at the latest.
pub fn answer<P: Pictures>(source: &dyn Source, asked: &Asked, deadline: Instant, pictures: P) -> Value {
    // Whether it records, before its segments: one that ends meanwhile had sealed its last segment before it said so.
    let live = source.live();
    let started = source.started();
    let segments = source.segments();
    let available_until = segments.last().map(|s| started + s.end);
    let instants = asked.instants();
    let mut pass = Pass::new(&instants, deadline, pictures);
    // From the last segment with a whole picture before the first one the range needs, in the same run of segments.
    let first = segments.iter().position(|s| started + s.end > asked.from).unwrap_or(segments.len());
    let mut start = first;
    while start > 0 && start < segments.len() && follows(&segments[start - 1], &segments[start]) {
        start -= 1;
        if segments[start].whole {
            break;
        }
    }
    let mut before: Option<&Segment> = None;
    for segment in &segments[start..] {
        if pass.cut() {
            break;
        }
        if let Some(b) = before
            && !follows(b, segment)
        {
            pass.ends(started + b.end);
        }
        if started + segment.start >= asked.to {
            // Read no further: what follows starts after the range, from the segment before or after a break.
            before = None;
            break;
        }
        before = Some(segment);
        let Some(records) = source.records(segment.n) else {
            pass.ends(started + segment.start);
            before = None;
            continue;
        };
        for (at, kind, bytes) in Records(&records) {
            let at = started + u64::from(at);
            if pass.cut() || at >= asked.to {
                break;
            }
            pass.record(at, kind, bytes);
        }
    }
    // After the last segment read: what is not sealed yet, or nothing recorded.
    match (before, available_until) {
        (_, Some(until)) if live => pass.until(until),
        // A session that records but has sealed nothing yet: nothing can be told of it yet.
        (_, None) if live => pass.until(0),
        (Some(last), _) => pass.ends(started + last.end),
        (None, _) => {}
    }
    pass.finish(asked, available_until.filter(|_| live), available_until)
}

/// Whether segment `next` goes on from `before`: the same watch of the display, nothing between them deleted.
fn follows(before: &Segment, next: &Segment) -> bool {
    next.n == before.n + 1 && next.starts != "watch"
}

/// A segment's records: when (milliseconds from the recording's start), what kind, and their bytes. A record cut short
/// ends them.
struct Records<'a>(&'a [u8]);

impl<'a> Iterator for Records<'a> {
    type Item = (u32, u8, &'a [u8]);
    fn next(&mut self) -> Option<Self::Item> {
        let head = self.0.get(..9)?;
        let at = u32::from_be_bytes(head[..4].try_into().expect("four bytes"));
        let length = u32::from_be_bytes(head[5..9].try_into().expect("four bytes")) as usize;
        let bytes = self.0.get(9..9 + length)?;
        let kind = head[4];
        self.0 = &self.0[9 + length..];
        Some((at, kind, bytes))
    }
}

/// A JPEG made, in base64, and of what: the picture's number in the pass and where the agent's arrow is.
struct Made {
    number: u64,
    pointer: Option<(u16, u16)>,
    jpeg: String,
}

/// The pass over the records, in time order, answering each instant once every record at or before it is read.
struct Pass<'a, P: Pictures> {
    /// The picture shown, when it was recorded, and its number in this pass. First, so that it is dropped before the
    /// decoder that made it.
    shown: Option<(u64, P::Picture, u64)>,
    pictures: P,
    instants: &'a [u64],
    next: usize,
    deadline: Instant,
    frames: Vec<Value>,
    bytes: usize,
    gaps: Vec<(u64, u64)>,
    /// Since when nothing is shown, if nothing is.
    blank_since: Option<u64>,
    /// A whole picture came since the screen was last blank: what follows decodes.
    keyed: bool,
    /// The units since the last one decoded (or the last whole picture), not decoded yet: when each came, and it.
    pending: Vec<(u64, Vec<u8>)>,
    pending_bytes: usize,
    pictures_decoded: u64,
    /// The screen's configuration: its epoch and size.
    config: Option<(u32, u16, u16)>,
    pointer: Option<(u16, u16)>,
    /// The last JPEG made, in base64, for which picture and pointer: an instant that shows the same is not encoded again.
    made: Option<Made>,
    /// The first instant not answered, once the answer is cut short.
    next_at: Option<u64>,
}

impl<'a, P: Pictures> Pass<'a, P> {
    fn new(instants: &'a [u64], deadline: Instant, pictures: P) -> Pass<'a, P> {
        Pass {
            shown: None,
            pictures,
            instants,
            next: 0,
            deadline,
            frames: Vec::new(),
            bytes: 0,
            gaps: Vec::new(),
            blank_since: Some(0),
            keyed: false,
            pending: Vec::new(),
            pending_bytes: 0,
            pictures_decoded: 0,
            config: None,
            pointer: None,
            made: None,
            next_at: None,
        }
    }

    fn done(&self) -> bool {
        self.next_at.is_some() || self.next >= self.instants.len()
    }

    /// Whether the answer was cut short: nothing after its cut is read. Once every instant is answered, the records up
    /// to the range's end are still read, without decoding, for where its last gap ends.
    fn cut(&self) -> bool {
        self.next_at.is_some()
    }

    /// One record, at `at`: every instant before it is answered first.
    fn record(&mut self, at: u64, kind: u8, bytes: &[u8]) {
        self.answer_before(at);
        if self.cut() {
            return;
        }
        match kind {
            MESSAGE => match Message::decode(bytes, Direction::ServerToClient) {
                Ok(Message::Config { epoch, width, height, .. }) => {
                    if self.config.is_some_and(|c| c != (epoch, width, height)) {
                        self.blank(at);
                    }
                    self.config = Some((epoch, width, height));
                }
                Ok(Message::Video { epoch, keyframe, payload, .. })
                    if self.config.is_some_and(|(e, _, _)| e == epoch) =>
                {
                    self.unit(at, keyframe, payload);
                }
                _ => {}
            },
            POINTER | PLACE if bytes.len() == 4 => {
                let (x, y) = (u16::from_be_bytes([bytes[0], bytes[1]]), u16::from_be_bytes([bytes[2], bytes[3]]));
                self.pointer = ((x, y) != (u16::MAX, u16::MAX)).then_some((x, y));
            }
            GAP => self.blank(at),
            _ => {}
        }
    }

    /// One unit of video, recorded at `at`.
    fn unit(&mut self, at: u64, keyframe: bool, payload: Vec<u8>) {
        if keyframe {
            // What came before it no instant needs: it starts the picture over.
            self.pending.clear();
            self.pending_bytes = 0;
            self.keyed = true;
        } else if !self.keyed {
            return;
        }
        if let Some(since) = self.blank_since.take() {
            self.gaps.push((since, at));
        }
        if self.done() {
            return;
        }
        self.pending_bytes += payload.len();
        self.pending.push((at, payload));
        if self.pending_bytes > MAX_PENDING {
            self.decode_pending();
        }
    }

    /// Nothing is shown from `at` on, until the next whole picture, which a fresh decoder starts from.
    fn blank(&mut self, at: u64) {
        self.blank_since.get_or_insert(at);
        self.keyed = false;
        self.pending.clear();
        self.pending_bytes = 0;
        self.shown = None;
        self.pictures.reset();
    }

    /// What was recorded ends at `at`: every instant before it is answered, and nothing is shown from it on.
    fn ends(&mut self, at: u64) {
        self.answer_before(at);
        self.blank(at);
    }

    /// Decodes what is pending: the picture shown is then the last one it gave.
    fn decode_pending(&mut self) {
        for (at, unit) in std::mem::take(&mut self.pending) {
            if Instant::now() > self.deadline {
                break;
            }
            match self.pictures.decode(&unit) {
                Ok(Some(picture)) => {
                    self.pictures_decoded += 1;
                    self.shown = Some((at, picture, self.pictures_decoded));
                }
                Ok(None) => {}
                Err(()) => {
                    // A unit that does not decode: nothing more until the next whole picture.
                    self.blank(at);
                    break;
                }
            }
        }
        self.pending_bytes = 0;
    }

    /// Answers every instant before `at`.
    fn answer_before(&mut self, at: u64) {
        while !self.done() && self.instants[self.next] < at {
            let instant = self.instants[self.next];
            if self.blank_since.is_none() {
                self.decode_pending();
            }
            if Instant::now() > self.deadline {
                self.next_at = Some(instant);
                return;
            }
            if self.blank_since.is_none() && !self.frame(instant) {
                return;
            }
            self.next += 1;
        }
    }

    /// The picture shown at `instant`, added to the answer; false once the answer is full.
    fn frame(&mut self, instant: u64) -> bool {
        let Some((captured, picture, number)) = &self.shown else {
            // Nothing came out of what was decoded yet: nothing to show until something does.
            self.blank_since = Some(instant);
            return true;
        };
        let (captured, number) = (*captured, *number);
        let jpeg = match &self.made {
            Some(made) if made.number == number && made.pointer == self.pointer => made.jpeg.clone(),
            _ => {
                let screen = self.config.map_or((0, 0), |(_, w, h)| (w, h));
                let Some(bytes) = self.pictures.jpeg(picture, screen, self.pointer) else {
                    self.blank_since = Some(instant);
                    return true;
                };
                let jpeg = base64::engine::general_purpose::STANDARD.encode(bytes);
                self.made = Some(Made { number, pointer: self.pointer, jpeg: jpeg.clone() });
                jpeg
            }
        };
        let size = jpeg.len() + 64;
        if self.frames.len() >= MAX_FRAMES || self.bytes + size > MAX_BYTES {
            self.next_at = Some(instant);
            return false;
        }
        self.bytes += size;
        self.frames.push(json!({"at": instant, "captured_at": captured, "jpeg": jpeg}));
        true
    }

    /// Answers every instant before `until`, up to which the recording is read; the first after it is left to `next_at`.
    fn until(&mut self, until: u64) {
        self.answer_before(until);
        if !self.done() {
            self.next_at = Some(self.instants[self.next]);
        }
    }

    /// The answer: every instant left is in a stretch with nothing recorded. While it records (`sealed_until`), no
    /// stretch goes past what is sealed.
    fn finish(mut self, asked: &Asked, sealed_until: Option<u64>, available_until: Option<u64>) -> Value {
        self.answer_before(u64::MAX);
        let end = self.next_at.unwrap_or(asked.to).min(sealed_until.unwrap_or(u64::MAX));
        if let Some(since) = self.blank_since {
            self.gaps.push((since, end));
        }
        let gaps: Vec<Value> = self
            .gaps
            .iter()
            .map(|&(from, to)| (from.max(asked.from), to.min(end)))
            .filter(|(from, to)| from < to)
            .map(|(from, to)| json!({"from": from, "to": to}))
            .collect();
        json!({"frames": self.frames, "gaps": gaps, "next_at": self.next_at, "available_until": available_until})
    }
}

/// The AV1 decoder, and the pictures it gives drawn and encoded.
pub struct Decoded(Option<crate::av1::Decoder>);

impl Decoded {
    pub fn new() -> Decoded {
        Decoded(None)
    }
}

impl Pictures for Decoded {
    type Picture = crate::av1::Picture;

    fn reset(&mut self) {
        self.0 = None;
    }

    fn decode(&mut self, unit: &[u8]) -> Result<Option<crate::av1::Picture>, ()> {
        if self.0.is_none() {
            self.0 = Some(crate::av1::Decoder::new().ok_or(())?);
        }
        self.0.as_mut().expect("opened").decode(unit).map_err(|_| ())
    }

    fn jpeg(&self, picture: &crate::av1::Picture, screen: (u16, u16), pointer: Option<(u16, u16)>) -> Option<Vec<u8>> {
        let (w, h) = picture.size();
        let (mut rgb, mut w, mut h) = (picture.rgb()?, w, h);
        if w > MAX_WIDTH {
            (rgb, w, h) = shrunk(&rgb, w, h, MAX_WIDTH);
        }
        if let Some((x, y)) = pointer
            && screen.0 > 0
            && screen.1 > 0
        {
            let place = (f64::from(x) * w as f64 / f64::from(screen.0), f64::from(y) * h as f64 / f64::from(screen.1));
            draw_arrow(&mut rgb, w, h, place);
        }
        let mut jpeg = Vec::new();
        jpeg_encoder::Encoder::new(&mut jpeg, QUALITY)
            .encode(&rgb, u16::try_from(w).ok()?, u16::try_from(h).ok()?, jpeg_encoder::ColorType::Rgb)
            .ok()?;
        Some(jpeg)
    }
}

/// An RGB picture `w` by `h` shrunk to `width` wide, each pixel the mean of those it covers.
fn shrunk(rgb: &[u8], w: usize, h: usize, width: usize) -> (Vec<u8>, usize, usize) {
    let height = (h * width).div_ceil(w).max(1);
    let mut out = vec![0u8; width * height * 3];
    for oy in 0..height {
        let (y0, y1) = (oy * h / height, ((oy + 1) * h / height).max(oy * h / height + 1));
        for ox in 0..width {
            let (x0, x1) = (ox * w / width, ((ox + 1) * w / width).max(ox * w / width + 1));
            let mut sum = [0u32; 3];
            for y in y0..y1 {
                for x in x0..x1 {
                    let i = (y * w + x) * 3;
                    for c in 0..3 {
                        sum[c] += u32::from(rgb[i + c]);
                    }
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let o = (oy * width + ox) * 3;
            for c in 0..3 {
                out[o + c] = (sum[c] / n) as u8;
            }
        }
    }
    (out, width, height)
}

/// The agent's arrow as the replay draws it (client/src/agent.ts): the landing's blue arrow, 28 pixels high, outlined in
/// white, its tip at `tip`.
fn draw_arrow(rgb: &mut [u8], w: usize, h: usize, tip: (f64, f64)) {
    // Its outline from the tip, at the replay's size: the path `M12 6 56 30 35 36 25 58Z` at half scale.
    const SHAPE: [(f64, f64); 4] = [(0.0, 0.0), (22.0, 12.0), (11.5, 15.0), (6.5, 26.0)];
    const BLUE: [u8; 3] = [0x24, 0x57, 0xf5];
    const WHITE: [u8; 3] = [0xff, 0xff, 0xff];
    const OUTLINE: f64 = 2.0;
    let points = SHAPE.map(|(x, y)| (tip.0 + x, tip.1 + y));
    let x0 = (tip.0 - OUTLINE - 1.0).floor().max(0.0) as usize;
    let y0 = (tip.1 - OUTLINE - 1.0).floor().max(0.0) as usize;
    let x1 = ((tip.0 + 22.0 + OUTLINE + 1.0).ceil().max(0.0) as usize).min(w);
    let y1 = ((tip.1 + 26.0 + OUTLINE + 1.0).ceil().max(0.0) as usize).min(h);
    for y in y0..y1 {
        for x in x0..x1 {
            let p = (x as f64 + 0.5, y as f64 + 0.5);
            let inside = contains(&points, p);
            let edge = (0..4).map(|i| distance(p, points[i], points[(i + 1) % 4])).fold(f64::MAX, f64::min);
            let color = if inside && edge > OUTLINE / 2.0 {
                BLUE
            } else if inside || edge <= OUTLINE / 2.0 + 0.5 {
                WHITE
            } else {
                continue;
            };
            let i = (y * w + x) * 3;
            rgb[i..i + 3].copy_from_slice(&color);
        }
    }
}

/// Whether `p` is inside the polygon `points`.
fn contains(points: &[(f64, f64)], p: (f64, f64)) -> bool {
    let mut inside = false;
    for i in 0..points.len() {
        let (a, b) = (points[i], points[(i + 1) % points.len()]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) {
            inside = !inside;
        }
    }
    inside
}

/// How far `p` is from the segment from `a` to `b`.
fn distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let t = (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::Duration;

    use display_protocol::{Codec, Rect, VERSION};

    use super::*;

    const STARTED: u64 = 1_000_000;

    /// A recording made of segments written here.
    struct Recorded {
        segments: Vec<(Segment, Vec<u8>)>,
        live: bool,
    }

    impl Source for Recorded {
        fn started(&self) -> u64 {
            STARTED
        }
        fn segments(&self) -> Vec<Segment> {
            self.segments.iter().map(|(s, _)| s.clone()).collect()
        }
        fn records(&self, n: u32) -> Option<Vec<u8>> {
            self.segments.iter().find(|(s, _)| s.n == n).map(|(_, r)| r.clone())
        }
        fn live(&self) -> bool {
            self.live
        }
    }

    /// A segment's records, as the recorder writes them.
    #[derive(Default)]
    struct Writing(Vec<u8>);

    impl Writing {
        fn push(mut self, at: u32, kind: u8, bytes: &[u8]) -> Writing {
            self.0.extend_from_slice(&at.to_be_bytes());
            self.0.push(kind);
            self.0.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            self.0.extend_from_slice(bytes);
            self
        }
        fn config(self, at: u32, epoch: u32) -> Writing {
            let config =
                Message::Config { version: VERSION, epoch, width: 1280, height: 800, codec: Codec::Av1, max_fps: 30 };
            self.push(at, MESSAGE, &config.encode())
        }
        /// A unit whose picture is `picture`, of the configuration at `epoch`.
        fn video(self, at: u32, epoch: u32, keyframe: bool, picture: u8) -> Writing {
            let rect = Rect { x: 0, y: 0, w: 1280, h: 800 };
            let video = Message::Video { epoch, revision: 1, rect, keyframe, timestamp_us: 0, payload: vec![picture] };
            self.push(at, MESSAGE, &video.encode())
        }
        fn key(self, at: u32, picture: u8) -> Writing {
            self.video(at, 1, true, picture)
        }
        fn delta(self, at: u32, picture: u8) -> Writing {
            self.video(at, 1, false, picture)
        }
        fn pointer(self, at: u32, place: Option<(u16, u16)>) -> Writing {
            let (x, y) = place.unwrap_or((u16::MAX, u16::MAX));
            let mut bytes = x.to_be_bytes().to_vec();
            bytes.extend_from_slice(&y.to_be_bytes());
            self.push(at, POINTER, &bytes)
        }
        fn gap(self, at: u32) -> Writing {
            self.push(at, GAP, &[])
        }
    }

    fn segment(n: u32, start: u64, end: u64, starts: &'static str, whole: bool) -> Segment {
        Segment { n, start, end, size: 0, starts, whole }
    }

    /// Stand-in pictures: a unit is the number of the picture it shows, and its JPEG says that number and the arrow's
    /// place. What was decoded and encoded is counted.
    #[derive(Clone, Default)]
    struct Stand {
        decoded: Rc<RefCell<Vec<u8>>>,
        encoded: Rc<RefCell<usize>>,
    }

    impl Pictures for Stand {
        type Picture = u8;
        fn reset(&mut self) {}
        fn decode(&mut self, unit: &[u8]) -> Result<Option<u8>, ()> {
            self.decoded.borrow_mut().push(unit[0]);
            if unit[0] == 0 { Err(()) } else { Ok(Some(unit[0])) }
        }
        fn jpeg(&self, picture: &u8, _: (u16, u16), pointer: Option<(u16, u16)>) -> Option<Vec<u8>> {
            *self.encoded.borrow_mut() += 1;
            Some(format!("{picture} {pointer:?}").into_bytes())
        }
    }

    fn asked(from: u64, to: u64, fps: &str) -> Asked {
        let (per, seconds) = decimal(fps).unwrap();
        Asked { from: STARTED + from, to: STARTED + to, per, seconds }
    }

    fn ask(recorded: &Recorded, from: u64, to: u64, fps: &str, pictures: &Stand) -> Value {
        let asked = asked(from, to, fps);
        answer(recorded, &asked, Instant::now() + Duration::from_secs(60), pictures.clone())
    }

    /// What each frame shows, by the stand-in's JPEG: its instant (from the start), and the picture and the arrow.
    fn shown(answer: &Value) -> Vec<(u64, String)> {
        let frames = answer["frames"].as_array().unwrap();
        let decode = |f: &Value| {
            let bytes = base64::engine::general_purpose::STANDARD.decode(f["jpeg"].as_str().unwrap()).unwrap();
            String::from_utf8(bytes).unwrap()
        };
        frames.iter().map(|f| (f["at"].as_u64().unwrap() - STARTED, decode(f))).collect()
    }

    fn gaps(answer: &Value) -> Vec<(u64, u64)> {
        let gaps = answer["gaps"].as_array().unwrap();
        gaps.iter().map(|g| (g["from"].as_u64().unwrap() - STARTED, g["to"].as_u64().unwrap() - STARTED)).collect()
    }

    fn query(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
    }

    #[test]
    fn the_instants_follow_from_the_range_and_the_rate_and_a_bad_query_says_why() {
        let asked = Asked::parse(&query(&[("from", "1000"), ("to", "4000"), ("fps", "1.5")])).unwrap();
        assert_eq!(asked.instants(), [1000, 1666, 2333, 3000, 3666]);
        let ten_minutes = Asked::parse(&query(&[("from", "0"), ("to", "600000"), ("fps", "5")])).unwrap();
        assert_eq!(ten_minutes.instants().len(), 3000);
        // floor(7 * 1000 / 1.12) is 6250 exactly, which a rate in floating point puts at 6249.
        let fractional = Asked::parse(&query(&[("from", "0"), ("to", "6251"), ("fps", "1.12")])).unwrap();
        assert_eq!(fractional.instants().last(), Some(&6250));
        assert_eq!(Asked::parse(&query(&[("from", "0"), ("to", "1000"), ("fps", "0.1")])).unwrap().instants(), [0]);
        // At the end of time: what would come after it is not an instant.
        let last = u64::MAX - 1;
        let at_the_end =
            Asked::parse(&query(&[("from", &last.to_string()), ("to", &u64::MAX.to_string()), ("fps", "1")]));
        assert_eq!(at_the_end.unwrap().instants(), [last]);
        for (pairs, why) in [
            (&[("to", "2"), ("fps", "1")][..], "from is missing"),
            (&[("from", "x"), ("to", "2"), ("fps", "1")][..], "from is not a time"),
            (&[("from", "1"), ("to", "2"), ("fps", "fast")][..], "fps is not a number"),
            (&[("from", "2"), ("to", "2"), ("fps", "1")][..], "from comes before to"),
            (&[("from", "0"), ("to", "600001"), ("fps", "1")][..], "at most 10 minutes"),
            (&[("from", "1"), ("to", "2"), ("fps", "0.09")][..], "fps is from 0.1 to 5"),
            (&[("from", "1"), ("to", "2"), ("fps", "NaN")][..], "fps is not a number"),
            (&[("from", "1"), ("to", "2"), ("fps", "1e0")][..], "fps is not a number"),
            (&[("from", "1"), ("to", "2"), ("fps", "0.0999999")][..], "fps is not a number"),
            (&[("from", "1"), ("to", "2"), ("fps", "0.099999")][..], "fps is from 0.1 to 5"),
            (&[("from", "1"), ("to", "2"), ("fps", "5.000001")][..], "fps is from 0.1 to 5"),
            (&[("from", "1"), ("to", "2"), ("fps", "5.5")][..], "fps is from 0.1 to 5"),
        ] {
            let refused = Asked::parse(&query(pairs)).unwrap_err();
            assert!(refused.contains(why), "{pairs:?}: {refused}");
        }
    }

    #[test]
    fn an_instant_shows_the_last_picture_at_or_before_it_and_only_what_it_needs_is_decoded() {
        let records = Writing::default()
            .config(0, 1)
            .key(100, 1)
            .delta(200, 2)
            .delta(300, 3)
            .delta(1500, 4)
            .key(1600, 5)
            .delta(1700, 6)
            .key(2000, 7)
            .delta(2100, 8)
            .gap(2500);
        let recorded = Recorded { segments: vec![(segment(0, 0, 2500, "watch", true), records.0)], live: false };
        let pictures = Stand::default();
        let answer = ask(&recorded, 0, 3001, "1", &pictures);
        assert_eq!(shown(&answer), [(1000, "3 None".to_owned()), (2000, "7 None".to_owned())]);
        let frames = answer["frames"].as_array().unwrap();
        assert_eq!(frames[0]["captured_at"], STARTED + 300);
        assert_eq!(frames[1]["captured_at"], STARTED + 2000, "a picture recorded at the instant itself");
        // Before the first picture, and after the gap that ended the watch.
        assert_eq!(gaps(&answer), [(0, 100), (2500, 3001)]);
        assert_eq!(answer["next_at"], Value::Null);
        assert_eq!(answer["available_until"], STARTED + 2500);
        // 4, 5 and 6 come after the instant at 1000 and before the whole picture at 2000: none of them was needed.
        assert_eq!(*pictures.decoded.borrow(), [1, 2, 3, 7]);
    }

    #[test]
    fn a_range_in_a_segment_that_goes_on_from_another_decodes_from_the_whole_picture_before_it() {
        let first = Writing::default().config(0, 1).key(100, 1).delta(29_000, 2);
        let second = Writing::default().config(30_000, 1).delta(31_000, 3);
        let third = Writing::default().config(60_000, 1).delta(61_000, 4);
        let segments = vec![
            (segment(0, 0, 30_000, "watch", true), first.0),
            (segment(1, 30_000, 60_000, "more", false), second.0),
            (segment(2, 60_000, 90_000, "more", false), third.0),
        ];
        let recorded = Recorded { segments, live: false };
        let pictures = Stand::default();
        let answer = ask(&recorded, 40_000, 41_000, "1", &pictures);
        assert_eq!(shown(&answer), [(40_000, "3 None".to_owned())]);
        assert!(gaps(&answer).is_empty());
        assert_eq!(*pictures.decoded.borrow(), [1, 2, 3], "nothing past the range");
    }

    #[test]
    fn a_new_watch_after_a_gap_and_a_new_configuration_show_nothing_until_their_whole_picture() {
        let first = Writing::default().config(0, 1).key(100, 1).gap(3000);
        let second = Writing::default()
            .config(5000, 1)
            .key(5200, 2)
            .config(6500, 2)
            .video(6600, 2, false, 3)
            .video(7500, 2, true, 4);
        let segments =
            vec![(segment(0, 0, 3000, "watch", true), first.0), (segment(1, 5000, 9000, "watch", true), second.0)];
        let recorded = Recorded { segments, live: false };
        let answer = ask(&recorded, 0, 9000, "1", &Stand::default());
        let want = [(1000, "1 None"), (2000, "1 None"), (6000, "2 None"), (8000, "4 None")];
        assert_eq!(shown(&answer), want.map(|(at, s)| (at, s.to_owned())));
        assert_eq!(gaps(&answer), [(0, 100), (3000, 5200), (6500, 7500)]);
    }

    #[test]
    fn the_agent_s_arrow_is_where_it_last_acted_and_a_picture_shown_again_is_not_encoded_again() {
        let records = Writing::default()
            .config(0, 1)
            .pointer(50, Some((10, 20)))
            .key(100, 1)
            .pointer(2500, Some((30, 40)))
            .pointer(4500, None);
        let recorded = Recorded { segments: vec![(segment(0, 0, 6000, "watch", true), records.0)], live: false };
        let pictures = Stand::default();
        let answer = ask(&recorded, 1000, 6000, "1", &pictures);
        let want = [
            (1000, "1 Some((10, 20))"),
            (2000, "1 Some((10, 20))"),
            (3000, "1 Some((30, 40))"),
            (4000, "1 Some((30, 40))"),
            (5000, "1 None"),
        ];
        assert_eq!(shown(&answer), want.map(|(at, s)| (at, s.to_owned())));
        assert_eq!(*pictures.encoded.borrow(), 3, "once for each place of the arrow");
    }

    #[test]
    fn a_full_answer_says_the_first_instant_it_left_and_a_late_one_stops_where_it_was() {
        let records = Writing::default().config(0, 1).key(10, 1);
        let recorded = Recorded { segments: vec![(segment(0, 0, 60_000, "watch", true), records.0)], live: false };
        let answer = ask(&recorded, 1000, 60_000, "1", &Stand::default());
        assert_eq!(answer["frames"].as_array().unwrap().len(), MAX_FRAMES);
        assert_eq!(answer["next_at"], STARTED + 1000 + MAX_FRAMES as u64 * 1000);
        assert!(gaps(&answer).is_empty());

        let asked = asked(1000, 5000, "1");
        let late = answer_of(&recorded, &asked, Instant::now() - Duration::from_secs(1));
        assert_eq!(late["frames"].as_array().unwrap().len(), 0);
        assert_eq!(late["next_at"], STARTED + 1000);
    }

    fn answer_of(recorded: &Recorded, asked: &Asked, deadline: Instant) -> Value {
        answer(recorded, asked, deadline, Stand::default())
    }

    #[test]
    fn while_it_records_what_is_not_sealed_yet_is_left_to_a_later_call() {
        let records = Writing::default().config(0, 1).key(100, 1);
        let recorded = Recorded { segments: vec![(segment(0, 0, 5000, "watch", true), records.0)], live: true };
        let answer = ask(&recorded, 0, 10_000, "1", &Stand::default());
        let want = [(1000, "1 None"), (2000, "1 None"), (3000, "1 None"), (4000, "1 None")];
        assert_eq!(shown(&answer), want.map(|(at, s)| (at, s.to_owned())));
        assert_eq!(answer["next_at"], STARTED + 5000);
        assert_eq!(answer["available_until"], STARTED + 5000);
        assert_eq!(gaps(&answer), [(0, 100)]);

        let nothing_yet = Recorded { segments: Vec::new(), live: true };
        let answer = ask(&nothing_yet, 0, 10_000, "1", &Stand::default());
        assert_eq!(answer["next_at"], STARTED);
        assert_eq!(answer["available_until"], Value::Null);
        assert!(shown(&answer).is_empty() && gaps(&answer).is_empty());
    }

    #[test]
    fn a_gap_inside_a_segment_ends_at_the_next_whole_picture_even_after_the_last_instant() {
        // The recorder's gap in the middle of a segment, the deltas after it shown nothing until a whole picture.
        let records = Writing::default().config(0, 1).key(100, 1).gap(1200).delta(1300, 2).key(2700, 3).delta(3500, 4);
        let recorded = Recorded { segments: vec![(segment(0, 0, 5000, "watch", true), records.0)], live: false };
        let answer = ask(&recorded, 1000, 4000, "1", &Stand::default());
        assert_eq!(shown(&answer), [(1000, "1 None".to_owned()), (3000, "3 None".to_owned())]);
        assert_eq!(gaps(&answer), [(1200, 2700)]);
        // Every instant answered before the first picture: the gap still ends where the picture came.
        let answer = ask(&recorded, 0, 1000, "1", &Stand::default());
        assert!(shown(&answer).is_empty());
        assert_eq!(gaps(&answer), [(0, 100)]);
    }

    #[test]
    fn while_it_records_no_gap_goes_past_what_is_sealed_nor_a_picture_past_a_new_watch() {
        let first = Writing::default().config(0, 1).key(100, 1).gap(1200);
        let recorded = Recorded { segments: vec![(segment(0, 0, 1500, "watch", true), first.0)], live: true };
        let answer = ask(&recorded, 0, 5000, "1", &Stand::default());
        assert_eq!(answer["next_at"], STARTED + 2000);
        assert_eq!(gaps(&answer), [(0, 100), (1200, 1500)], "after what is sealed nothing is known yet");

        // Two watches with nothing kept between them, the second starting where the range ends.
        let first = Writing::default().config(0, 1).key(100, 1);
        let second = Writing::default().config(3000, 1).key(3100, 2);
        let segments =
            vec![(segment(0, 0, 1000, "watch", true), first.0), (segment(1, 3000, 4000, "watch", true), second.0)];
        let recorded = Recorded { segments, live: true };
        let answer = ask(&recorded, 0, 3000, "1", &Stand::default());
        assert!(shown(&answer).is_empty(), "the first watch's picture is not shown past its end");
        assert_eq!(gaps(&answer), [(0, 100), (1000, 3000)]);
        assert_eq!(answer["next_at"], Value::Null);
    }

    #[test]
    fn a_unit_that_does_not_decode_shows_nothing_until_the_next_whole_picture() {
        let records = Writing::default().config(0, 1).key(100, 1).delta(1500, 0).delta(1600, 2).key(2500, 3);
        let recorded = Recorded { segments: vec![(segment(0, 0, 4000, "watch", true), records.0)], live: false };
        let answer = ask(&recorded, 1000, 4000, "1", &Stand::default());
        assert_eq!(shown(&answer), [(1000, "1 None".to_owned()), (3000, "3 None".to_owned())]);
        assert_eq!(gaps(&answer), [(1500, 2500)]);
    }

    #[test]
    fn a_larger_picture_is_shrunk_by_the_mean_of_what_it_covers_and_the_arrow_is_blue_inside_and_white_around() {
        let rgb = [10, 20, 30, 30, 40, 50, 0, 0, 0, 100, 100, 100, 50, 60, 70, 70, 80, 90, 0, 0, 0, 100, 100, 100];
        let (small, w, h) = shrunk(&rgb, 4, 2, 2);
        assert_eq!((w, h), (2, 1));
        assert_eq!(small, [40, 50, 60, 50, 50, 50]);

        let (w, h) = (60, 60);
        let mut picture = vec![0u8; w * h * 3];
        draw_arrow(&mut picture, w, h, (10.0, 10.0));
        let at = |picture: &[u8], x: usize, y: usize| picture[(y * w + x) * 3..(y * w + x) * 3 + 3].to_vec();
        assert_eq!(at(&picture, 17, 16), [0x24, 0x57, 0xf5], "inside");
        assert_eq!(at(&picture, 10, 10), [0xff, 0xff, 0xff], "its tip, on the outline");
        assert_eq!(at(&picture, 40, 40), [0, 0, 0], "away from it");
        // At the picture's edge, it is cut, not wrapped.
        draw_arrow(&mut picture, w, h, (55.0, 55.0));
        assert_eq!(at(&picture, 2, 2), [0, 0, 0]);
        assert_eq!(at(&picture, 59, 59), [0x24, 0x57, 0xf5]);
    }
}
