//! Downloads streamed from Chromium's own files to the display while Chromium writes them.
//!
//! Every file created in /downloads is followed by inode through its renames (inotify: create, both halves of a move,
//! open, close-after-write). Chromium writes a new download into a temporary dot file, renames it to
//! `<name>.crdownload` once its target is known, and renames that to `<name>` when it is complete. From that first
//! move on the download is streamed: read in order up to its size, written to a socket pair whose other end the
//! display holds, and the pages handed on are punched out of the file, so a download of any size stays within a few
//! tens of MiB of the tmpfs, at the person's pace (see `gate`).
//!
//! The person must get exactly the bytes of Chromium's final file, or a failed download. Chromium truncates or
//! rewrites a download only when a new writer opens it (a resumption or restart after an interruption), and the
//! previous writer closed it first. So:
//! - the fence: once streaming, a close-after-write freezes the stream; the next close-or-move of the file must be
//!   its move to a plain name (Chromium's Rename closes, then renames), else it fails. Two generations' closes always
//!   have the second open between them, so they never merge in the queue; a queue overflow fails every stream;
//! - happens-before: after every read, and before its bytes go on, the queued events are handled, so a read that saw
//!   any byte of a later generation finds the earlier generation's close and drops them;
//! - the first move itself may expose a file whose writer already closed (interrupted before its target was known),
//!   which no event distinguishes, so the bytes written by then are pinned (never punched) and their hash compared
//!   with the file once it is complete: a different prefix fails the download.
//!
//! Everything else is delivered only complete (an "Unconfirmed" intermediate, a download whose prefix is too large to
//! pin, a temporary file never moved, a page's save renamed into place), and nothing is ever taken that is written in
//! place without a rename, but one: a page saved as one file (MHTML), which Chromium writes in place into the name the
//! portal reserved for it, and closes once, after its last part. It is delivered at that close only if it then ends with
//! the closing boundary its own header declares, which Chromium writes last: a save cut short never has it.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{ErrorKind, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustix::fs::inotify::{self, ReadFlags};
use rustix::fs::{AtFlags, FallocateFlags, FileType, Mode, OFlags};
use sha2::{Digest, Sha256};
use wayland_client::Proxy;

use crate::cdp::{Lookup, Sizes};
use crate::files::protocol::easi_files_v1::{EasiFilesV1, REQ_DOWNLOAD_BEGAN_SINCE};
use crate::gate::{Gate, Held};
use crate::portal::Shared;

/// Chromium's suffix for a download in progress, and the prefix of `Unconfirmed <number>.crdownload`, its name for one
/// whose target is not confirmed.
const PARTIAL: &str = ".crdownload";
const UNCONFIRMED: &str = "Unconfirmed ";
const MIB: u64 = 1024 * 1024;
/// Largest prefix one stream may pin, and all of them together.
const PIN: u64 = 16 * MIB;
const PINNED_TOTAL: u64 = 48 * MIB;
/// Bytes read from a file at once.
const STEP: usize = 256 * 1024;
/// A stream whose file was closed must reach its plain name within this time.
const CLOSE_WITHIN: Duration = Duration::from_secs(5);
/// A temporary file never moved is delivered only complete after this time.
const TEMPORARY_FOR: Duration = Duration::from_secs(5);
/// Files followed at once. One more fails the session: a file not followed would hold the gate closed for good once
/// past its allowance (see `gate`).
const MAX_TRACKED: usize = 256;
/// How long a download's announcement waits for Chromium to say its size.
const SIZE_WITHIN: Duration = Duration::from_secs(1);
/// How long an announced download nobody receives stays under the gate's allowance (an agent's, with no person).
const UNRECEIVED_FOR: Duration = Duration::from_secs(5);
/// How often files are looked at while any is being streamed or discarded.
pub const TICK: Duration = Duration::from_millis(10);

pub struct Downloads {
    notify: OwnedFd,
    dir: OwnedFd,
    /// The launcher's own directory inside it, not watched, where finished files are removed.
    aside: OwnedFd,
    files: EasiFilesV1,
    gate: Arc<Gate>,
    shared: Arc<Shared>,
    sizes: Arc<Sizes>,
    tracked: Vec<Tracked>,
    /// The first half of a move, until its arrival.
    moving: Option<Move>,
    next_id: u32,
    /// Reserved names no longer followed (abandoned to make room), with when each was reserved: what arrives at one is
    /// dated from then (see [`Downloads::reservation`]). At most [`MAX_TRACKED`]: past it reservations stay
    /// followed, so no date is forgotten (the session fails once as many files are followed as may be).
    reserved: HashMap<CString, Instant>,
    /// When the launcher started following downloads: the date of every file whose events were lost.
    started: Instant,
}

/// A move out of a name, until its arrival is handled.
struct Move {
    cookie: u32,
    /// The file it moved, if followed.
    from: Option<u64>,
    /// The name it moved from.
    name: CString,
    /// The date recorded under that name (see [`Downloads::reserved`]), which goes with it.
    carried: Option<Instant>,
}

struct Tracked {
    ino: u64,
    name: CString,
    file: Arc<File>,
    phase: Phase,
    /// When it came into being (see [`born`]), or what dates it (the name reserved for it, see
    /// [`Downloads::reservation`]): a candidate stays under the gate's allowance at most [`TEMPORARY_FOR`].
    since: Instant,
    /// Since when it has had no name while still linked (moved out of this directory, or moved within it before that
    /// move was handled): one whose move does not name it again within [`TEMPORARY_FOR`] left, and is let go of.
    unnamed: Option<Instant>,
}

enum Phase {
    /// Chromium's temporary file: not read until it is named.
    Temporary(Instant),
    /// Delivered only once complete.
    Waiting,
    /// Any other file (a reserved name, a page's save in place): delivered only if renamed to a plain name, or, a page
    /// saved as one file into its reservation, once whole (see [`whole_mhtml`]).
    Other,
    Streaming(Box<Stream>),
    /// Its bytes are gone (handed on, then refused or failed): punched as Chromium writes, removed when complete.
    Discarding,
    /// Forgotten at the end of this pass.
    Gone,
}

impl Phase {
    /// Whether a file in this phase, not read yet, dates what takes its name (a reservation, or a file delivered only
    /// complete): its deletion takes its name, and unlinked it keeps its name until its event says why.
    fn dates_its_name(&self) -> bool {
        matches!(self, Phase::Other | Phase::Waiting)
    }
}

struct Stream {
    id: u32,
    socket: UnixStream,
    /// The display's end and name until it is announced, which waits up to [`SIZE_WITHIN`] for Chromium to say its
    /// size; when it was announced; and whether it left the gate's allowance (received, or unreceived for
    /// [`UNRECEIVED_FOR`]).
    theirs: Option<UnixStream>,
    shown: String,
    born: Instant,
    announced: Option<Instant>,
    free: bool,
    /// Bytes the socket took, and the last read with how much of it the socket took (emptied once it took it all).
    sent: u64,
    pending: Vec<u8>,
    pending_at: usize,
    punched: u64,
    /// The prefix written before the first move, and the hash of what was handed on of it.
    pinned: u64,
    hasher: Sha256,
    received: bool,
    /// When the file was closed (the fence), and its size once it reached its plain name (no writer then).
    closing: Option<Instant>,
    done: Option<u64>,
}

/// What a name says about the file it names.
#[derive(PartialEq)]
enum Kind {
    Temporary,
    Partial,
    Unconfirmed,
    Plain,
}

/// Header bytes searched for an MHTML file's boundary: room for a page's title of any length Chromium copies into it.
const MHTML_HEADER: u64 = 1024 * 1024;

/// Whether `file` is a whole MHTML file: its header's own `Content-Type` field (the page's title, which Chromium copies
/// into `Subject`, may hold anything printable, but no line break) names a multipart boundary, and that boundary's
/// closing delimiter (`--boundary--`) is its last line.
fn whole_mhtml(file: &File) -> bool {
    let Ok(size) = file.metadata().map(|m| m.len()) else { return false };
    let mut head = vec![0; size.min(MHTML_HEADER) as usize];
    if file.read_exact_at(&mut head, 0).is_err() {
        return false;
    }
    let Some(end) = head.windows(4).position(|w| w == b"\r\n\r\n") else { return false };
    // The header's fields, unfolded: a line that starts with a space or a tab goes on with the field before it.
    let mut fields: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&head[..end]).split("\r\n") {
        match fields.last_mut() {
            Some(field) if line.starts_with([' ', '\t']) => field.push_str(line),
            _ => fields.push(line.to_owned()),
        }
    }
    let content_type = fields.iter().find_map(|field| {
        let (name, value) = field.split_once(':')?;
        name.trim().eq_ignore_ascii_case("content-type").then_some(value)
    });
    let boundary = content_type.and_then(|value| {
        value.split(';').find_map(|parameter| {
            let (name, value) = parameter.split_once('=')?;
            name.trim().eq_ignore_ascii_case("boundary").then(|| value.trim().trim_matches('"'))
        })
    });
    let Some(boundary) = boundary.filter(|b| !b.is_empty()) else { return false };
    let closing = format!("--{boundary}--");
    let length = (closing.len() as u64 + 8).min(size);
    let mut tail = vec![0; length as usize];
    if file.read_exact_at(&mut tail, size - length).is_err() {
        return false;
    }
    let tail = tail.trim_ascii_end();
    tail.ends_with(closing.as_bytes()) && tail.len() > closing.len() && tail[tail.len() - closing.len() - 1] == b'\n'
}

fn kind(name: &CStr) -> Kind {
    let text = name.to_string_lossy();
    if text.starts_with('.') {
        Kind::Temporary
    } else if unconfirmed(&text) {
        Kind::Unconfirmed
    } else if text.ends_with(PARTIAL) {
        Kind::Partial
    } else {
        Kind::Plain
    }
}

/// What a move from `from` names the file at `to`: its completion drops the suffix its name in progress added, even to
/// a name that ends with it already (`report.crdownload` is written as `report.crdownload.crdownload`).
fn moved_kind(from: &CStr, to: &CStr) -> Kind {
    if from.to_bytes().strip_suffix(PARTIAL.as_bytes()) == Some(to.to_bytes()) { Kind::Plain } else { kind(to) }
}

/// The file system stamps a birth with its coarse clock, up to a tick before it happened: a birth time is taken as this
/// much later. Chromium can begin a person's own download (a page's file, a save) within a tick of the press that asked
/// for it, which an earlier date would refuse; one the agent's work began within this long before the person's first
/// press may pass for theirs instead (see docs/security.md, Downloads).
const BORN_WITHIN: Duration = Duration::from_millis(10);

/// When `file` came into being, on the clock `Instant` reads (see [`BORN_WITHIN`]), never later than now: from its
/// birth time, which no rename changes, so a file whose creation is handled late is dated all the same. None when the
/// file system does not keep it. One stamped after now (the wall clock was set back since) cannot be dated: it is
/// `floor` (the launcher's start), so it passes for no newer lease's.
fn born(file: &File, floor: Instant) -> Option<Instant> {
    let born = file.metadata().ok()?.created().ok()?;
    // Now on this clock first: a pause before the other is read only makes the date earlier.
    let now = Instant::now();
    let Ok(ago) = std::time::SystemTime::now().duration_since(born) else { return Some(floor) };
    Some(now.checked_sub(ago.saturating_sub(BORN_WITHIN)).unwrap_or(floor))
}

/// Whether `name` is exactly `Unconfirmed <number>.crdownload`: a download of its own named `Unconfirmed …` streams.
fn unconfirmed(name: &str) -> bool {
    let number = name.strip_prefix(UNCONFIRMED).and_then(|n| n.strip_suffix(PARTIAL));
    number.is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

impl Downloads {
    pub fn new(
        (notify, dir, aside): (OwnedFd, OwnedFd, OwnedFd),
        files: EasiFilesV1,
        gate: Arc<Gate>,
        shared: Arc<Shared>,
        sizes: Arc<Sizes>,
    ) -> Downloads {
        Downloads {
            notify,
            dir,
            aside,
            files,
            gate,
            shared,
            sizes,
            tracked: Vec::new(),
            moving: None,
            next_id: 0,
            reserved: HashMap::new(),
            started: Instant::now(),
        }
    }

    pub fn notify(&self) -> &OwnedFd {
        &self.notify
    }

    /// The sockets that have bytes waiting for room.
    pub fn blocked_sockets(&self) -> Vec<&UnixStream> {
        self.tracked
            .iter()
            .filter_map(|t| match &t.phase {
                Phase::Streaming(s) if !s.pending.is_empty() => Some(&s.socket),
                _ => None,
            })
            .collect()
    }

    /// How long the loop may sleep: a tick while anything is streamed, discarded, or temporary.
    pub fn timeout(&self) -> Option<Duration> {
        let busy = self.tracked.iter().any(|t| match t.phase {
            Phase::Streaming(_) | Phase::Discarding | Phase::Temporary(_) => true,
            // Until a reservation's allowance has run out.
            Phase::Other if t.since.elapsed() < TEMPORARY_FOR + 2 * TICK => true,
            // Until one with no name, still linked, is let go of.
            _ => t.name.is_empty() && !matches!(t.phase, Phase::Gone),
        });
        busy.then_some(TICK)
    }

    /// The display started receiving download `id`.
    pub fn reading(&mut self, id: u32) {
        let Some((ino, stream)) = self.stream_mut(id) else { return };
        stream.received = true;
        stream.free = true;
        self.held(ino, |held| {
            held.received = true;
            held.pre = false;
        });
    }

    /// The display reads no more of download `id`: the rest is discarded (a complete file is removed at once).
    pub fn stop(&mut self, id: u32) {
        if let Some(index) = self.tracked.iter().position(|t| matches!(&t.phase, Phase::Streaming(s) if s.id == id)) {
            self.discard(index);
        }
    }

    fn discard(&mut self, index: usize) {
        let complete = matches!(&self.tracked[index].phase, Phase::Streaming(s) if s.done.is_some());
        if complete {
            self.remove(index);
        } else {
            self.tracked[index].phase = Phase::Discarding;
            self.not_received(self.tracked[index].ino);
        }
    }

    fn stream_mut(&mut self, id: u32) -> Option<(u64, &mut Stream)> {
        self.tracked.iter_mut().find_map(|t| match &mut t.phase {
            Phase::Streaming(s) if s.id == id => Some((t.ino, s.as_mut())),
            _ => None,
        })
    }

    /// Changes what the gate holds of `ino`, if it holds it.
    fn held(&self, ino: u64, change: impl FnOnce(&mut Held)) {
        if let Some(held) = self.gate.held.lock().unwrap().get_mut(&ino) {
            change(held);
        }
    }

    fn not_received(&self, ino: u64) {
        self.held(ino, |held| {
            held.received = false;
            held.pinned = 0;
            held.pre = false;
        });
    }

    /// A temporary file left the gate's allowance: admitted, or delivered only complete.
    fn admitted(&self, ino: u64) {
        self.held(ino, |held| held.pre = false);
    }

    /// Handles every queued event.
    pub fn events(&mut self) -> Result<(), String> {
        let mut buffer = [std::mem::MaybeUninit::<u8>::uninit(); 4096];
        loop {
            let mut reader = inotify::Reader::new(&self.notify, &mut buffer);
            let mut batch = Vec::new();
            loop {
                match reader.next() {
                    Ok(event) => batch.push((event.events(), event.cookie(), event.file_name().map(CStr::to_owned))),
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(e) => return Err(format!("inotify: {e}")),
                }
            }
            if batch.is_empty() {
                return Ok(());
            }
            for (events, cookie, name) in batch {
                self.event(events, cookie, name)?;
            }
        }
    }

    fn event(&mut self, events: ReadFlags, cookie: u32, name: Option<CString>) -> Result<(), String> {
        if events.contains(ReadFlags::QUEUE_OVERFLOW) {
            return self.overflowed();
        }
        let Some(name) = name else { return Ok(()) };
        if events.contains(ReadFlags::CREATE) {
            self.created(&name)?;
        } else if events.contains(ReadFlags::MOVED_FROM) {
            // Its arrival names it again (found by its inode); with none (moved out of this directory), it is let go of
            // (see `tick`), and the date recorded under that name goes with it.
            let from = self.unname(&name);
            let carried = self.reserved.remove(&name);
            self.moving = Some(Move { cookie, from, name, carried });
        } else if events.contains(ReadFlags::MOVED_TO) {
            let moving = self.moving.take().filter(|m| m.cookie == cookie);
            self.moved(moving, name)?;
        } else if events.contains(ReadFlags::DELETE) {
            self.left(&name);
        } else if events.contains(ReadFlags::CLOSE_WRITE)
            && let Some(i) = self.by_name(&name)
        {
            match &mut self.tracked[i].phase {
                Phase::Streaming(s) if s.done.is_none() => {
                    if s.closing.is_none() {
                        s.closing = Some(Instant::now());
                    } else {
                        // A second writer closed it before it was complete: another generation wrote it.
                        self.fail(i);
                    }
                }
                Phase::Other => self.saved_page(i, &name)?,
                _ => {}
            }
        }
        Ok(())
    }

    /// A page Chromium saved as one file into the name the portal reserved for it: delivered once whole, and the name
    /// forgotten then. Its reservation's own creation closes it empty, which is not whole.
    fn saved_page(&mut self, index: usize, name: &CStr) -> Result<(), String> {
        let name = name.to_string_lossy();
        if !name.ends_with(crate::portal::SINGLE_FILE) || !self.shared.saves.lock().unwrap().contains_key(name.as_ref())
        {
            return Ok(());
        }
        if whole_mhtml(&self.tracked[index].file) {
            self.shared.saves.lock().unwrap().remove(name.as_ref());
            self.complete(index)?;
        }
        Ok(())
    }

    /// Records that `name`, no longer followed, dates what arrives at it from `since` (see [`Downloads::reserved`]);
    /// an error, which ends the session, rather than forget a date past the bound.
    fn record(&mut self, name: CString, since: Instant) -> Result<(), String> {
        if Self::remember(&mut self.reserved, name, since) {
            Ok(())
        } else {
            Err(format!("downloads: more than {MAX_TRACKED} reservations no longer followed"))
        }
    }

    /// Keeps the earliest date recorded for `name`, within the bound (see [`Downloads::reserved`]); false when there
    /// is no room for it.
    fn remember(reserved: &mut HashMap<CString, Instant>, name: CString, since: Instant) -> bool {
        if reserved.len() >= MAX_TRACKED && !reserved.contains_key(&name) {
            return false;
        }
        reserved.entry(name).and_modify(|at| *at = (*at).min(since)).or_insert(since);
        true
    }

    /// `name` holds nothing any more: deleted (a download Chromium cancelled). What was there is nothing's, and a newer
    /// file at its name has its own date: it loses the name, and goes at the next tick (a stream fails then).
    fn left(&mut self, name: &CStr) {
        self.unname(name);
        self.reserved.remove(name);
    }

    /// Takes `name` from the file followed by it, which no longer has it (moved or deleted), still holding its place
    /// until the next tick; its inode. Only when that name no longer holds it: a newer file it may already be, opened
    /// by a creation handled before this, keeps its name.
    fn unname(&mut self, name: &CStr) -> Option<u64> {
        let i = self.by_name(name).filter(|&i| !self.holds(name, self.tracked[i].ino))?;
        self.tracked[i].name = CString::default();
        Some(self.tracked[i].ino)
    }

    /// Whether `name` holds the file `ino` now (not when it holds another, or nothing).
    fn holds(&self, name: &CStr, ino: u64) -> bool {
        rustix::fs::statat(&self.dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|stat| stat.st_ino == ino)
    }

    /// The index of `ino` if it is followed.
    fn followed(&self, ino: u64) -> Option<usize> {
        self.tracked.iter().position(|t| t.ino == ino && !matches!(t.phase, Phase::Gone))
    }

    fn by_name(&self, name: &CStr) -> Option<usize> {
        self.tracked.iter().position(|t| !matches!(t.phase, Phase::Gone) && t.name.as_c_str() == name)
    }

    /// Events were lost: nothing streamed can be trusted, and names are found again by inode.
    fn overflowed(&mut self) -> Result<(), String> {
        eprintln!("browser-launch: downloads: events were lost; downloads in progress fail");
        for i in 0..self.tracked.len() {
            match self.tracked[i].phase {
                Phase::Streaming(_) => self.fail(i),
                Phase::Temporary(_) => self.tracked[i].phase = Phase::Waiting,
                _ => {}
            }
            self.admitted(self.tracked[i].ino);
        }
        // Found again whole, or the session ends: what is not found would be taken as gone.
        let entries =
            rustix::fs::Dir::read_from(&self.dir).map_err(|e| format!("downloads: after lost events: {e}"))?;
        let mut names = HashMap::new();
        for entry in entries {
            let entry = entry.map_err(|e| format!("downloads: after lost events: {e}"))?;
            if entry.file_type() == FileType::RegularFile {
                names.insert(entry.ino(), entry.file_name().to_owned());
            }
        }
        // What happened meanwhile cannot be dated: every file followed or found is taken as begun when the launcher
        // started, so none passes for a newer control lease's (see `files::download_began`). A reservation no name
        // holds any more (its move or deletion was among the events lost) goes at the next tick.
        // A discarded download found complete (its last rename, from the name it had, was among the events lost) is
        // removed, as that rename would have.
        let mut completed = Vec::new();
        let mut removed = Vec::new();
        // One whose move out was handled, not its arrival, had the name that move took.
        let pending = self.moving.as_ref().and_then(|m| m.from.map(|ino| (ino, m.name.clone())));
        for (i, t) in self.tracked.iter_mut().enumerate() {
            let name = names.get(&t.ino).cloned().unwrap_or_default();
            let previous = match &pending {
                Some((ino, moved)) if t.name.is_empty() && *ino == t.ino => moved,
                _ => &t.name,
            };
            if matches!(t.phase, Phase::Discarding) && !name.is_empty() && moved_kind(previous, &name) == Kind::Plain {
                completed.push(i);
            }
            t.name = name;
            t.since = self.started;
        }
        for i in completed {
            removed.push(self.tracked[i].name.clone());
            self.remove(i);
        }
        // Records of names that hold nothing any more: their deletion was among the events lost.
        self.reserved.retain(|name, _| names.values().any(|n| n == name));
        // Files whose creation was lost: followed, delivered only complete if Chromium completes them; one empty under a
        // name Chromium or the portal reserves is a reservation, as when its creation is seen.
        // One gone from its name before it could be opened keeps that date for what arrives from that name.
        for (_, name) in names {
            if self.by_name(&name).is_some() || removed.contains(&name) {
                continue;
            }
            let Some((ino, file)) = self.open(&name, false) else {
                self.record(name, self.started)?;
                continue;
            };
            let reservation =
                file.metadata().is_ok_and(|m| m.len() == 0) && matches!(kind(&name), Kind::Partial | Kind::Plain);
            let index = self.track(ino, name, file, if reservation { Phase::Other } else { Phase::Waiting })?;
            self.tracked[index].since = self.started;
        }
        Ok(())
    }

    /// Opens a file by name, without following a link or blocking, if it is a regular file: for writing (to punch
    /// it) only when it may be streamed, since closing a file opened for writing is an event the fence reads.
    fn open(&self, name: &CStr, writable: bool) -> Option<(u64, Arc<File>)> {
        let access = if writable { OFlags::RDWR } else { OFlags::RDONLY };
        let flags = access | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOCTTY;
        let fd = rustix::fs::openat(&self.dir, name, flags, Mode::empty()).ok()?;
        let stat = rustix::fs::fstat(&fd).ok()?;
        (FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile)
            .then(|| (stat.st_ino, Arc::new(File::from(fd))))
    }

    /// Follows `ino`, unless it is followed already; an error when as many files are followed as may be.
    fn track(&mut self, ino: u64, name: CString, file: Arc<File>, phase: Phase) -> Result<usize, String> {
        if let Some(i) = self.followed(ino) {
            return Ok(i);
        }
        if self.full() {
            self.forget_abandoned();
        }
        if self.full() {
            return Err(format!("downloads: more than {MAX_TRACKED} files at once"));
        }
        // A temporary file, or a `.crdownload` name (an empty reservation, or a temporary file renamed over it before
        // its creation was handled), stays under the gate's allowance until a move classifies it.
        let pre =
            matches!(phase, Phase::Temporary(_)) || (matches!(phase, Phase::Other) && kind(&name) == Kind::Partial);
        self.gate.held.lock().unwrap().insert(ino, Held { file: file.clone(), pinned: 0, received: false, pre });
        // Where the file system keeps no birth time (tmpfs on older kernels), when its creation is handled: within
        // milliseconds, the launcher's loop waking on it (see docs/security.md, Downloads).
        let since = born(&file, self.started).unwrap_or_else(Instant::now);
        self.tracked.push(Tracked { ino, name, file, phase, since, unnamed: None });
        Ok(self.tracked.len() - 1)
    }

    /// Whether as many files are followed as may be. Forgotten ones still hold their places until the end of the pass,
    /// so no index held across the events handled meanwhile moves.
    fn full(&self) -> bool {
        // Forgotten ones keep their descriptors until the pass ends: at most as many again.
        self.tracked.len() >= 2 * MAX_TRACKED
            || self.tracked.iter().filter(|t| !matches!(t.phase, Phase::Gone)).count() >= MAX_TRACKED
    }

    /// Stops following the names reserved for saves that never arrived, still empty, so they hold no place newer files
    /// need. Each file stays, keeping its name reserved (see `portal::reserve_name`).
    fn forget_abandoned(&mut self) {
        let saves = self.shared.saves.lock().unwrap();
        for t in &mut self.tracked {
            // One deleted (see `left`) is nothing's: it goes now, without a record, rather than at the next tick.
            let deleted = t.name.is_empty()
                && !matches!(t.phase, Phase::Streaming(_) | Phase::Gone)
                && t.file.metadata().is_ok_and(|m| m.nlink() == 0);
            if deleted {
                t.phase = Phase::Gone;
                continue;
            }
            let abandoned = matches!(t.phase, Phase::Other)
                && !t.name.is_empty()
                && t.since.elapsed() >= crate::portal::SAVE_FOR
                && saves
                    .get(t.name.to_string_lossy().as_ref())
                    .is_none_or(|at| at.elapsed() >= crate::portal::SAVE_FOR)
                && t.file.metadata().is_ok_and(|m| m.len() == 0);
            // A save that still arrives at one is dated from its reservation all the same, so only as many go as can be
            // recorded (the rest stay followed). The gate lets go of them with every file gone (see `tick`).
            if abandoned && Self::remember(&mut self.reserved, t.name.clone(), t.since) {
                t.phase = Phase::Gone;
            }
        }
    }

    /// A new name. What it names is opened now, so it may already be another file renamed over it: one followed
    /// already keeps its own history. Chromium creates `<name>.crdownload` and `<name>` empty, to reserve them, and
    /// renames its temporary file over them; only a temporary file is ever read.
    fn created(&mut self, name: &CStr) -> Result<(), String> {
        let Some((ino, file)) = self.open(name, kind(name) == Kind::Temporary) else { return Ok(()) };
        let phase = match kind(name) {
            Kind::Temporary => Phase::Temporary(Instant::now()),
            Kind::Unconfirmed => Phase::Waiting,
            Kind::Partial | Kind::Plain => Phase::Other,
        };
        self.track(ino, name.to_owned(), file, phase)?;
        Ok(())
    }

    /// `name` was moved in, by the move `moving` when it began inside this directory.
    fn moved(&mut self, moving: Option<Move>, name: CString) -> Result<(), String> {
        let (from, from_name, carried) = moving.map_or((None, None, None), |m| (m.from, Some(m.name), m.carried));
        let temporary = from_name.as_deref().is_some_and(|n| kind(n) == Kind::Temporary);
        // A download discarded already (an earlier lease's, refused or failed) that recovery after lost events follows
        // by its new name is the file moved: it is removed as its move says, never opened again as a new one.
        let from = from.or_else(|| {
            let i = self.by_name(&name)?;
            let t = &self.tracked[i];
            (matches!(t.phase, Phase::Discarding) && self.holds(&name, t.ino)).then_some(t.ino)
        });
        // A file the move replaced is gone; what it replaced and dates its name (see [`Phase::dates_its_name`]) dates
        // what took it: a reservation, or, with no known source, the moved file itself, opened there by a creation
        // handled late or by recovery after lost events (it is opened again as the move says). An earlier date only
        // ever keeps a download from a newer control lease. A date recorded under the name it moved from (it had moved
        // on before its earlier move was handled) is its own.
        let replaced = [self.reservation(&name, from), carried].into_iter().flatten().min();
        if let Some(i) = self.by_name(&name)
            && Some(self.tracked[i].ino) != from
        {
            self.forget(i);
        }
        let index = match from.and_then(|ino| self.followed(ino)) {
            Some(i) => i,
            None => {
                // Not followed: renamed before its creation was handled, or never seen. A temporary file keeps its
                // temporary history; anything else is delivered only complete.
                let temporary = temporary || kind(&name) == Kind::Temporary;
                let Some((ino, file)) = self.open(&name, temporary) else {
                    // Moved on already: what it replaced still dates it, recorded under this name until the move on
                    // from it (or its deletion) is handled.
                    if let Some(reserved) = replaced {
                        self.record(name, reserved)?;
                    }
                    return Ok(());
                };
                let phase = if temporary { Phase::Temporary(Instant::now()) } else { Phase::Waiting };
                self.track(ino, name.clone(), file, phase)?
            }
        };
        if let Some(reserved) = replaced {
            self.tracked[index].since = self.tracked[index].since.min(reserved);
        }
        // By the name it was moved from: one renamed before its first name was followed has only that.
        let to = moved_kind(from_name.as_deref().unwrap_or(&self.tracked[index].name), &name);
        self.tracked[index].name = name.clone();
        self.tracked[index].unnamed = None;
        if to == Kind::Plain {
            self.shared.saves.lock().unwrap().remove(name.to_string_lossy().as_ref());
        }
        let t = &mut self.tracked[index];
        let size = t.file.metadata().map(|m| m.len()).unwrap_or(0);
        match (&mut t.phase, to) {
            (Phase::Temporary(_), Kind::Partial) => self.start(index)?,
            (Phase::Temporary(_), Kind::Unconfirmed) => {
                t.phase = Phase::Waiting;
                let ino = t.ino;
                self.admitted(ino);
            }
            (Phase::Temporary(_) | Phase::Waiting | Phase::Other, Kind::Plain) => self.complete(index)?,
            // No writer is open once Chromium renamed it complete (its Rename closes first).
            (Phase::Streaming(s), Kind::Plain) => s.done = Some(size),
            (Phase::Streaming(_), _) => self.fail(index),
            (Phase::Discarding, Kind::Plain) => self.remove(index),
            _ => {}
        }
        Ok(())
    }

    /// Starts streaming a file named `<name>.crdownload`, pinning what it holds now; delivered complete instead if that
    /// is more than may be pinned.
    fn start(&mut self, index: usize) -> Result<(), String> {
        let size = self.tracked[index].file.metadata().map(|m| m.len()).unwrap_or(u64::MAX);
        let pinned: u64 = self
            .tracked
            .iter()
            .map(|t| match &t.phase {
                Phase::Streaming(s) => s.pinned,
                _ => 0,
            })
            .sum();
        if size > PIN || pinned + size > PINNED_TOTAL {
            self.tracked[index].phase = Phase::Waiting;
            self.admitted(self.tracked[index].ino);
            return Ok(());
        }
        let shown = self.tracked[index].name.to_string_lossy();
        let shown = shown.strip_suffix(PARTIAL).unwrap_or(&shown).to_owned();
        self.stream(index, shown, size, None)
    }

    /// Streams a complete file (it reached its plain name; nothing writes it any more).
    fn complete(&mut self, index: usize) -> Result<(), String> {
        let size = self.tracked[index].file.metadata().map(|m| m.len()).unwrap_or(0);
        let shown = self.tracked[index].name.to_string_lossy().into_owned();
        self.stream(index, shown, 0, Some(size))
    }

    /// Streams file `index` as `shown`. A socket it cannot have fails the session, as one file more than may be followed
    /// does: not streamed, it would hold the gate closed for good once past its allowance.
    fn stream(&mut self, index: usize, shown: String, pinned: u64, done: Option<u64>) -> Result<(), String> {
        let (ours, theirs) = UnixStream::pair()
            .and_then(|(o, t)| o.set_nonblocking(true).map(|()| (o, t)))
            .map_err(|e| format!("downloads: a download's socket: {e}"))?;
        self.next_id = self.next_id.wrapping_add(1);
        let id = self.next_id;
        self.held(self.tracked[index].ino, |held| held.pinned = pinned);
        let reserved =
            CString::new(shown.as_str()).ok().and_then(|name| self.reservation(&name, Some(self.tracked[index].ino)));
        let t = &mut self.tracked[index];
        t.since = reserved.map_or(t.since, |reserved| t.since.min(reserved));
        t.phase = Phase::Streaming(Box::new(Stream {
            id,
            socket: ours,
            theirs: Some(theirs),
            shown,
            born: Instant::now(),
            announced: None,
            free: false,
            sent: 0,
            pending: Vec::new(),
            pending_at: 0,
            punched: 0,
            pinned,
            hasher: Sha256::new(),
            received: false,
            closing: None,
            done,
        }));
        Ok(())
    }

    /// When `name` was reserved, for the file (not `except`, an inode) that arrives at it: a save began when it was asked
    /// for (the portal reserves its name, see `portal::reserve_name`), and any download when Chromium reserved its name,
    /// not when it was written or renamed into place, so it goes to the control lease that asked. From the reservation
    /// still followed, or the record of one no longer followed, which goes: it arrived.
    fn reservation(&mut self, name: &CStr, except: Option<u64>) -> Option<Instant> {
        let followed = self
            .tracked
            .iter()
            .find(|t| Some(t.ino) != except && t.phase.dates_its_name() && t.name.as_c_str() == name)
            .map(|t| t.since);
        followed.into_iter().chain(self.reserved.remove(name)).min()
    }

    /// The person's download fails; the rest of the file is discarded.
    fn fail(&mut self, index: usize) {
        if let Phase::Streaming(s) = &self.tracked[index].phase {
            self.files.fail_download(s.id);
        }
        self.discard(index);
    }

    /// Stops following a file (it no longer has its name).
    fn forget(&mut self, index: usize) {
        if let Phase::Streaming(s) = &self.tracked[index].phase
            && s.done.is_none()
        {
            self.fail(index);
        }
        self.tracked[index].phase = Phase::Gone;
    }

    /// Removes a file from the directory, if its name still holds it, and forgets it. It is moved into the launcher's
    /// own unwatched directory first and removed there, so closing it later says nothing about a newer file that
    /// takes its name.
    fn remove(&mut self, index: usize) {
        // Out of the gate's view first, so its inode is never taken for a newer file's.
        self.gate.held.lock().unwrap().remove(&self.tracked[index].ino);
        let same = self.holds(&self.tracked[index].name, self.tracked[index].ino);
        let t = &mut self.tracked[index];
        let aside = t.ino.to_string();
        if same && rustix::fs::renameat(&self.dir, t.name.as_c_str(), &self.aside, aside.as_str()).is_ok() {
            let _ = rustix::fs::unlinkat(&self.aside, aside.as_str(), AtFlags::empty());
        }
        t.phase = Phase::Gone;
    }

    /// One pass: streams what the display can take, discards, ages temporary files, and forgets what is gone.
    pub fn tick(&mut self) -> Result<(), String> {
        enum Act {
            Fail,
            Pump,
            Wait,
            Admit,
            Punch(u64),
            Nothing,
        }
        let mut index = 0;
        while index < self.tracked.len() {
            let t = &self.tracked[index];
            let (links, size) = t.file.metadata().map(|m| (m.nlink(), m.len())).unwrap_or((0, 0));
            // Moved out of this directory: its writer's close would never be seen here.
            let lost = links != 0 && t.name.is_empty() && t.unnamed.is_some_and(|at| at.elapsed() >= TEMPORARY_FOR);
            let act = match &t.phase {
                Phase::Streaming(s)
                    if s.done.is_none()
                        && (links == 0 || lost || s.closing.is_some_and(|c| c.elapsed() >= CLOSE_WITHIN)) =>
                {
                    Act::Fail
                }
                Phase::Streaming(_) => Act::Pump,
                Phase::Temporary(at) if at.elapsed() >= TEMPORARY_FOR => Act::Wait,
                Phase::Other if t.since.elapsed() >= TEMPORARY_FOR => Act::Admit,
                Phase::Discarding => Act::Punch(size),
                _ => Act::Nothing,
            };
            match act {
                Act::Fail => self.fail(index),
                Act::Pump => self.pump(index)?,
                Act::Admit => self.admitted(self.tracked[index].ino),
                Act::Wait => {
                    self.tracked[index].phase = Phase::Waiting;
                    self.admitted(self.tracked[index].ino);
                }
                Act::Punch(size) => {
                    let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
                    let _ = rustix::fs::fallocate(&*self.tracked[index].file, flags, 0, size);
                }
                Act::Nothing => {}
            }
            // A reservation unlinked keeps its name until its event says why: the move of what took its name, which it
            // dates, or its deletion, which takes its name. One still linked with no name (its move out took it) is let
            // go of unless its arrival names it again soon (one moved out of this directory never is).
            let t = &mut self.tracked[index];
            let named = t.phase.dates_its_name() && !t.name.is_empty();
            if links == 0 && !matches!(&t.phase, Phase::Streaming(_)) && !named {
                t.phase = Phase::Gone;
            }
            if links != 0
                && t.name.is_empty()
                && !matches!(&t.phase, Phase::Gone)
                && t.unnamed.get_or_insert_with(Instant::now).elapsed() >= TEMPORARY_FOR
                && !matches!(&t.phase, Phase::Streaming(_))
            {
                t.phase = Phase::Gone;
            }
            index += 1;
        }
        let mut held = self.gate.held.lock().unwrap();
        self.tracked.retain(|t| {
            let keep = !matches!(t.phase, Phase::Gone);
            if !keep && held.get(&t.ino).is_some_and(|h| Arc::ptr_eq(&h.file, &t.file)) {
                held.remove(&t.ino);
            }
            keep
        });
        Ok(())
    }

    /// Announces stream `index` to the display once its size is settled: a complete file's own, the one Chromium said
    /// (matched to exactly one of its downloads), or none after [`SIZE_WITHIN`]. False while it waits.
    fn announce(&mut self, index: usize) -> bool {
        let t = &mut self.tracked[index];
        let since = t.since;
        let Phase::Streaming(s) = &mut t.phase else { return false };
        if s.announced.is_some() {
            if !s.free && s.announced.is_some_and(|at| at.elapsed() >= UNRECEIVED_FOR) {
                s.free = true;
                let ino = t.ino;
                self.admitted(ino);
            }
            return true;
        }
        // Asked even for a complete file, which takes the download it could be all the same.
        let last = s.done.is_some() || s.born.elapsed() >= SIZE_WITHIN;
        let size = match self.sizes.lookup(&s.shown, last) {
            Lookup::Wait => return false,
            Lookup::Size(size) => s.done.or(size),
        };
        let Some(theirs) = s.theirs.take() else { return false };
        let (hi, lo) = size.map_or((0, 0), |size| ((size >> 32) as u32, size as u32));
        // When it began, on the monotonic clock the display reads too, so the display gives it to whoever had control
        // then, however late this is and however long the message takes.
        if self.files.version() >= REQ_DOWNLOAD_BEGAN_SINCE {
            let now =
                Duration::try_from(rustix::time::clock_gettime(rustix::time::ClockId::Monotonic)).unwrap_or_default();
            let began = u64::try_from(now.saturating_sub(since.elapsed()).as_nanos()).unwrap_or(u64::MAX);
            self.files.download_began(s.id, (began >> 32) as u32, began as u32);
        }
        self.files.start_download(s.id, theirs.as_fd(), s.shown.clone(), u32::from(size.is_some()), hi, lo);
        s.announced = Some(Instant::now());
        true
    }

    /// Hands the display what it can take of stream `index`.
    fn pump(&mut self, index: usize) -> Result<(), String> {
        if !self.announce(index) {
            return Ok(());
        }
        loop {
            let t = &mut self.tracked[index];
            let file = t.file.clone();
            let Phase::Streaming(s) = &mut t.phase else { return Ok(()) };
            if !s.pending.is_empty() {
                match s.socket.write(&s.pending[s.pending_at..]) {
                    Ok(n) => {
                        if s.sent < s.pinned {
                            let upto = (s.pinned - s.sent).min(n as u64) as usize;
                            s.hasher.update(&s.pending[s.pending_at..s.pending_at + upto]);
                        }
                        s.pending_at += n;
                        if s.pending_at == s.pending.len() {
                            s.pending.clear();
                            s.pending_at = 0;
                        }
                        s.sent += n as u64;
                        if s.received {
                            self.gate.drained(n as u64);
                        }
                        // Handed on: those whole pages leave the tmpfs (the pinned prefix stays).
                        let from = s.punched.max(s.pinned.next_multiple_of(4096));
                        let to = s.sent & !4095;
                        if to > from {
                            let flags = FallocateFlags::PUNCH_HOLE | FallocateFlags::KEEP_SIZE;
                            let _ = rustix::fs::fallocate(&*file, flags, from, to - from);
                            s.punched = to;
                        }
                        continue;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => return Ok(()),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Err(_) => {
                        // The display closed its end.
                        self.discard(index);
                        return Ok(());
                    }
                }
            }
            if let Some(size) = s.done
                && s.sent >= size
            {
                return self.finish(index);
            }
            if s.closing.is_some() && s.done.is_none() {
                // Frozen until the file reaches its plain name.
                return Ok(());
            }
            let limit = s.done.unwrap_or_else(|| file.metadata().map(|m| m.len()).unwrap_or(0));
            if s.sent >= limit {
                return Ok(());
            }
            let mut chunk = vec![0u8; ((limit - s.sent) as usize).min(STEP)];
            let n = match file.read_at(&mut chunk, s.sent) {
                Ok(0) => return Ok(()),
                Ok(n) => n,
                Err(_) => {
                    self.fail(index);
                    return Ok(());
                }
            };
            chunk.truncate(n);
            // Before these bytes go on, every event queued so far: a later generation's bytes come with an earlier
            // close already queued.
            self.events()?;
            let Phase::Streaming(s) = &mut self.tracked[index].phase else { return Ok(()) };
            if s.closing.is_some() && s.done.is_none() {
                return Ok(());
            }
            s.pending = chunk;
        }
    }

    /// Every byte was handed on: the prefix is checked against the complete file, the socket closed, the display told,
    /// and the file removed.
    fn finish(&mut self, index: usize) -> Result<(), String> {
        let t = &mut self.tracked[index];
        let Phase::Streaming(s) = std::mem::replace(&mut t.phase, Phase::Discarding) else { return Ok(()) };
        let Stream { id, socket, pinned, hasher, done, .. } = *s;
        let mut prefix = vec![0u8; pinned as usize];
        let same = t.file.read_exact_at(&mut prefix, 0).is_ok() && Sha256::digest(&prefix) == hasher.finalize();
        drop(socket);
        if same {
            let size = done.unwrap_or(0);
            self.files.end_download(id, (size >> 32) as u32, size as u32);
        } else {
            eprintln!("browser-launch: downloads: a download's beginning changed after it was handed on; it fails");
            self.files.fail_download(id);
        }
        self.remove(index);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chromium_s_own_unconfirmed_name_waits_for_its_target() {
        let of = |name: &str| kind(&CString::new(name).unwrap());
        assert!(of("Unconfirmed 123456.crdownload") == Kind::Unconfirmed);
        for streamed in ["Unconfirmed report.bin.crdownload", "Unconfirmed .crdownload", "Unconfirmed 12 3.crdownload"]
        {
            assert!(of(streamed) == Kind::Partial, "{streamed}");
        }
    }

    #[test]
    fn a_download_completes_as_its_name_in_progress_loses_its_suffix() {
        let moved = |from: &str, to: &str| moved_kind(&CString::new(from).unwrap(), &CString::new(to).unwrap());
        assert!(moved("report.pdf.crdownload", "report.pdf") == Kind::Plain);
        assert!(moved("report.crdownload.crdownload", "report.crdownload") == Kind::Plain);
        assert!(moved(".com.google.Chrome.x1", "report.crdownload.crdownload") == Kind::Partial);
    }

    /// Downloads in `dir`, told only of the files created and moved there, with no display behind them.
    fn watched(dir: &str) -> Downloads {
        use wayland_client::Proxy;
        let wayland = wayland_client::Connection::from_socket(UnixStream::pair().unwrap().0).unwrap();
        let files = EasiFilesV1::inert(wayland.backend().downgrade());
        let shared = crate::portal::Shared::new(files.clone(), wayland);
        Downloads::new(crate::files::watching(dir).unwrap(), files, Gate::new(dir), shared, Arc::default())
    }

    #[test]
    fn a_file_past_those_followed_at_once_fails_the_session_rather_than_hold_the_network_back() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        for n in 0..MAX_TRACKED {
            std::fs::write(format!("{dir}/{n}"), b"").unwrap();
        }
        downloads.events().unwrap();
        std::fs::write(format!("{dir}/one more"), b"").unwrap();
        assert_eq!(downloads.events(), Err(format!("downloads: more than {MAX_TRACKED} files at once")));
    }

    #[test]
    fn a_download_its_socket_cannot_be_made_for_fails_the_session_rather_than_hold_the_network_back() {
        const NAME: &str =
            "a_download_its_socket_cannot_be_made_for_fails_the_session_rather_than_hold_the_network_back";
        const CHILD: &str = "DOWNLOADS_OUT_OF_DESCRIPTORS";
        // Out of descriptors in a process of its own: every other test shares this one's.
        if std::env::var_os(CHILD).is_none() {
            let test = format!("{}::{NAME}", module_path!().split_once("::").unwrap().1);
            let exe = std::env::current_exe().unwrap();
            let out = std::process::Command::new(exe).args(["--exact", &test]).env(CHILD, "1").output().unwrap();
            let shown = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && shown.contains("1 passed"), "{shown}");
            return;
        }
        use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::write(format!("{dir}/.org.chromium.Chromium.x1"), b"partial").unwrap();
        downloads.events().unwrap();
        // The lowest free descriptor, and every one past it, beyond the limit.
        let free = File::open("/dev/null").unwrap();
        let lowest = std::os::fd::AsRawFd::as_raw_fd(&free) as u64;
        drop(free);
        setrlimit(Resource::Nofile, Rlimit { current: Some(lowest), maximum: getrlimit(Resource::Nofile).maximum })
            .unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.x1"), format!("{dir}/report.bin.crdownload")).unwrap();
        let failed = downloads.events().unwrap_err();
        assert!(failed.starts_with("downloads: a download's socket: "), "{failed}");
    }

    /// A save is dated from when its name was reserved, whether Chromium renames it into place complete or streams it
    /// under `.crdownload` first: the control lease that asked for it is the one it goes to.
    #[test]
    fn a_save_is_dated_from_its_reservation_however_it_arrives() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        let asked = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        for name in ["whole.pdf", "streamed.pdf"] {
            std::fs::write(format!("{dir}/{name}"), b"").unwrap();
            downloads.shared.saves.lock().unwrap().insert(name.to_owned(), asked);
        }
        std::fs::write(format!("{dir}/.org.chromium.Chromium.a"), b"a whole save").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.b"), b"a streamed save").unwrap();
        downloads.events().unwrap();
        // Reserved a minute ago.
        for t in downloads.tracked.iter_mut().filter(|t| t.name.as_bytes().ends_with(b".pdf")) {
            t.since = asked;
        }
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.a"), format!("{dir}/whole.pdf")).unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.b"), format!("{dir}/streamed.pdf.crdownload")).unwrap();
        downloads.events().unwrap();
        for shown in ["whole.pdf", "streamed.pdf"] {
            let t = downloads
                .tracked
                .iter()
                .find(|t| matches!(&t.phase, Phase::Streaming(s) if s.shown == shown))
                .unwrap_or_else(|| panic!("{shown} is not streamed"));
            assert_eq!(t.since, asked, "{shown} is dated from when it was asked for");
        }
        assert!(!downloads.shared.saves.lock().unwrap().contains_key("whole.pdf"), "the whole save arrived");
    }

    /// A file whose creation is handled late (the launcher behind its events) is dated from when it came into being.
    #[test]
    fn a_file_is_dated_from_when_it_came_into_being() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::write(format!("{dir}/late.pdf"), b"").unwrap();
        let written = Instant::now();
        std::thread::sleep(Duration::from_millis(200));
        downloads.events().unwrap();
        let since = downloads.tracked[downloads.by_name(c"late.pdf").unwrap()].since;
        // From its birth time where the file system keeps one; elsewhere from when its creation was handled.
        if std::fs::metadata(format!("{dir}/late.pdf")).unwrap().created().is_ok() {
            assert!(since < written + Duration::from_millis(50), "dated {:?} after it was written", since - written);
        } else {
            assert!(since >= written + Duration::from_millis(200), "dated when its creation was handled");
        }
        let before = Instant::now();
        std::fs::write(format!("{dir}/fresh.pdf"), b"").unwrap();
        let after = Instant::now();
        downloads.events().unwrap();
        let since = downloads.tracked[downloads.by_name(c"fresh.pdf").unwrap()].since;
        // Never earlier than it came into being, however coarse the file system's clock, nor much later, where it keeps
        // birth times.
        if std::fs::metadata(format!("{dir}/fresh.pdf")).unwrap().created().is_ok() {
            assert!(since >= before, "dated {:?} before it came into being", before.saturating_duration_since(since));
            assert!(since <= after + BORN_WITHIN, "dated {:?} late", since.saturating_duration_since(after));
        }
    }

    /// A move out of this directory takes the name from what it moved, not from a newer file made under that name
    /// before the move was handled, and takes along the date recorded under that name.
    #[test]
    fn a_move_out_takes_only_its_own_file_s_name_and_date() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::create_dir(format!("{dir}/elsewhere")).unwrap();
        std::fs::write(format!("{dir}/again.pdf"), b"").unwrap();
        std::fs::rename(format!("{dir}/again.pdf"), format!("{dir}/elsewhere/again.pdf")).unwrap();
        std::fs::write(format!("{dir}/again.pdf"), b"").unwrap();
        downloads.events().unwrap();
        assert!(downloads.by_name(c"again.pdf").is_some(), "the newer file keeps its name");
        downloads.reserved.insert(c"abandoned.pdf".to_owned(), Instant::now());
        std::fs::write(format!("{dir}/abandoned.pdf"), b"").unwrap();
        downloads.events().unwrap();
        downloads.tracked.retain(|t| t.name.as_c_str() != c"abandoned.pdf");
        std::fs::rename(format!("{dir}/abandoned.pdf"), format!("{dir}/elsewhere/abandoned.pdf")).unwrap();
        downloads.events().unwrap();
        assert!(!downloads.reserved.contains_key(c"abandoned.pdf"), "its date went with it");
    }

    /// A reservation no longer followed (abandoned to make room for newer files, or unlinked by the save that replaced
    /// it before that move was handled) still dates what arrives at its name: a late save never passes for a newer
    /// control lease's.
    #[test]
    fn a_save_arriving_at_a_reservation_no_longer_followed_is_dated_from_it_all_the_same() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        let abandoned = Instant::now().checked_sub(Duration::from_secs(900)).unwrap();
        let raced = Instant::now().checked_sub(Duration::from_secs(1800)).unwrap();
        downloads.reserved.insert(c"late.pdf".to_owned(), abandoned);
        std::fs::write(format!("{dir}/raced.pdf"), b"").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.a"), b"a late save").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.b"), b"a raced save").unwrap();
        downloads.events().unwrap();
        let reservation = downloads.tracked.iter_mut().find(|t| t.name.as_c_str() == c"raced.pdf").unwrap();
        reservation.since = raced;
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.a"), format!("{dir}/late.pdf")).unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.b"), format!("{dir}/raced.pdf")).unwrap();
        // The replaced reservation, unlinked, is seen before the move that replaced it: it stays followed. So does one
        // followed as delivered only complete.
        let waiting = downloads.tracked.iter_mut().find(|t| t.name.as_c_str() == c"raced.pdf").unwrap();
        waiting.phase = Phase::Waiting;
        downloads.tick().unwrap();
        downloads.events().unwrap();
        let since = |shown: &str| {
            downloads.tracked.iter().find_map(|t| match &t.phase {
                Phase::Streaming(s) if s.shown == shown => Some(t.since),
                _ => None,
            })
        };
        assert_eq!(since("late.pdf"), Some(abandoned), "dated from its abandoned reservation");
        assert_eq!(since("raced.pdf"), Some(raced), "dated from its reservation, unlinked before the move was seen");
        assert!(downloads.reserved.is_empty(), "the reservations' records went once they arrived");
        // A reservation deleted, followed or no longer followed, leaves no date for a newer file at its name.
        downloads.reserved.insert(c"abandoned.pdf".to_owned(), abandoned);
        std::fs::write(format!("{dir}/cancelled.pdf"), b"").unwrap();
        std::fs::write(format!("{dir}/abandoned.pdf"), b"").unwrap();
        downloads.events().unwrap();
        downloads.tracked.retain(|t| t.name.as_c_str() != c"abandoned.pdf");
        std::fs::remove_file(format!("{dir}/cancelled.pdf")).unwrap();
        std::fs::remove_file(format!("{dir}/abandoned.pdf")).unwrap();
        downloads.tick().unwrap();
        downloads.events().unwrap();
        assert!(downloads.reserved.is_empty(), "a deleted reservation leaves no record");
        assert!(downloads.by_name(c"cancelled.pdf").is_none(), "nor is it followed");
        // Moved out of this directory, it loses its name at once, and is let go of once its move could not still name
        // it again.
        std::fs::create_dir(format!("{dir}/elsewhere")).unwrap();
        std::fs::write(format!("{dir}/away.pdf"), b"").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/away.pdf"), format!("{dir}/elsewhere/away.pdf")).unwrap();
        downloads.events().unwrap();
        downloads.tick().unwrap();
        assert!(downloads.by_name(c"away.pdf").is_none(), "nor is one moved out");
        let away = downloads.tracked.iter_mut().find(|t| t.unnamed.is_some()).unwrap();
        away.unnamed = Instant::now().checked_sub(TEMPORARY_FOR);
        let ino = away.ino;
        downloads.tick().unwrap();
        assert!(!downloads.tracked.iter().any(|t| t.ino == ino), "let go of");
        assert!(!downloads.gate.held.lock().unwrap().contains_key(&ino), "and out of the gate's view");
        // Moved out and deleted there before any tick: let go of at the next one, and its name dates nothing.
        std::fs::write(format!("{dir}/gone.pdf"), b"").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/gone.pdf"), format!("{dir}/elsewhere/gone.pdf")).unwrap();
        downloads.events().unwrap();
        assert_eq!(downloads.timeout(), Some(TICK), "a tick comes to let go of it");
        std::fs::remove_file(format!("{dir}/elsewhere/gone.pdf")).unwrap();
        downloads.tick().unwrap();
        assert!(downloads.by_name(c"gone.pdf").is_none() && downloads.tracked.iter().all(|t| !t.name.is_empty()));
        // A temporary file deleted is let go of too, whatever it becomes before the next tick.
        std::fs::write(format!("{dir}/.org.chromium.Chromium.t"), b"temporary").unwrap();
        downloads.events().unwrap();
        std::fs::remove_file(format!("{dir}/.org.chromium.Chromium.t")).unwrap();
        downloads.events().unwrap();
        let i = downloads.tracked.iter().position(|t| matches!(t.phase, Phase::Temporary(_))).unwrap();
        downloads.tracked[i].phase = Phase::Waiting;
        downloads.tick().unwrap();
        assert!(!downloads.tracked.iter().any(|t| matches!(t.phase, Phase::Waiting)), "the deleted file is let go of");
        // Deleted and made again before either was handled: the newer one keeps its name.
        std::fs::write(format!("{dir}/again.pdf"), b"").unwrap();
        std::fs::remove_file(format!("{dir}/again.pdf")).unwrap();
        std::fs::write(format!("{dir}/again.pdf"), b"").unwrap();
        downloads.events().unwrap();
        assert!(downloads.by_name(c"again.pdf").is_some(), "the newer reservation is still followed by its name");
    }

    /// After events were lost nothing can be dated: every file followed or found then, and whatever arrives at a
    /// reservation found then, is taken as begun when the launcher started, never as a newer control lease's. An empty
    /// file under a reserved name is still followed as a reservation.
    #[test]
    fn after_lost_events_every_file_is_dated_from_the_launcher_s_start() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        downloads.started = Instant::now().checked_sub(Duration::from_secs(600)).unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.a"), b"a download").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.a"), format!("{dir}/kept.pdf")).unwrap();
        std::fs::write(format!("{dir}/found.pdf"), b"").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.b"), b"a save").unwrap();
        downloads.overflowed().unwrap();
        let found = downloads.by_name(c"found.pdf").unwrap();
        assert!(matches!(downloads.tracked[found].phase, Phase::Other), "followed as a reservation");
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.b"), format!("{dir}/found.pdf")).unwrap();
        downloads.events().unwrap();
        let since = |shown: &str| {
            downloads.tracked.iter().find_map(|t| match &t.phase {
                Phase::Streaming(s) if s.shown == shown => Some(t.since),
                _ => None,
            })
        };
        assert_eq!(since("kept.pdf"), Some(downloads.started), "renamed while events were lost");
        assert_eq!(since("found.pdf"), Some(downloads.started), "arrived at a reservation found then");
    }

    /// A reservation deleted, then old enough to be abandoned before the next tick lets it go, leaves no record: none
    /// takes a place a later reservation's date needs.
    #[test]
    fn a_deleted_reservation_is_never_recorded_as_abandoned() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        for n in 0..MAX_TRACKED - 1 {
            downloads.reserved.insert(CString::new(format!("old {n}.pdf")).unwrap(), Instant::now());
        }
        std::fs::write(format!("{dir}/deleted.pdf"), b"").unwrap();
        downloads.events().unwrap();
        let old = Instant::now().checked_sub(crate::portal::SAVE_FOR + Duration::from_secs(1)).unwrap();
        downloads.tracked.iter_mut().for_each(|t| t.since = old);
        std::fs::remove_file(format!("{dir}/deleted.pdf")).unwrap();
        downloads.events().unwrap();
        downloads.forget_abandoned();
        assert_eq!(downloads.reserved.len(), MAX_TRACKED - 1, "{:?}", downloads.reserved.keys().last());
    }

    /// A download renamed over its `.crdownload` reservation, then on to its final name, before any of it was handled,
    /// is dated from that reservation all the same.
    #[test]
    fn a_download_moved_on_before_its_rename_was_handled_keeps_its_reservation_s_date() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        let reserved = Instant::now().checked_sub(Duration::from_secs(60)).unwrap();
        std::fs::write(format!("{dir}/quick.bin.crdownload"), b"").unwrap();
        downloads.events().unwrap();
        downloads.tracked.iter_mut().for_each(|t| t.since = reserved);
        std::fs::write(format!("{dir}/.org.chromium.Chromium.q"), b"whole").unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.q"), format!("{dir}/quick.bin.crdownload")).unwrap();
        std::fs::rename(format!("{dir}/quick.bin.crdownload"), format!("{dir}/quick.bin")).unwrap();
        downloads.events().unwrap();
        let since = downloads.tracked.iter().find_map(|t| match &t.phase {
            Phase::Streaming(s) if s.shown == "quick.bin" => Some(t.since),
            _ => None,
        });
        assert_eq!(since, Some(reserved));
        assert!(downloads.reserved.is_empty(), "its record went once it arrived");

        // Found again by recovery after lost events under its in-progress name, then moved on before that rename was
        // handled: dated from the launcher's start all the same.
        downloads.started = Instant::now().checked_sub(Duration::from_secs(600)).unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.r"), b"partial").unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.r"), format!("{dir}/recovered.bin.crdownload")).unwrap();
        downloads.overflowed().unwrap();
        std::fs::rename(format!("{dir}/recovered.bin.crdownload"), format!("{dir}/recovered.bin")).unwrap();
        downloads.events().unwrap();
        let since = downloads.tracked.iter().find_map(|t| match &t.phase {
            Phase::Streaming(s) if s.shown == "recovered.bin" => Some(t.since),
            _ => None,
        });
        assert_eq!(since, Some(downloads.started));

        // Cancelled instead: deleted under its in-progress name, it leaves no date for a later download of that name.
        std::fs::write(format!("{dir}/gone.bin.crdownload"), b"").unwrap();
        downloads.events().unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.g"), b"partial").unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.g"), format!("{dir}/gone.bin.crdownload")).unwrap();
        std::fs::remove_file(format!("{dir}/gone.bin.crdownload")).unwrap();
        downloads.events().unwrap();
        assert!(downloads.reserved.is_empty(), "no date left for a later download of that name");

        // With no room to record it, the session ends rather than date it anew.
        for n in 0..MAX_TRACKED {
            downloads.reserved.insert(CString::new(format!("old {n}.pdf")).unwrap(), Instant::now());
        }
        std::fs::write(format!("{dir}/full.bin.crdownload"), b"").unwrap();
        downloads.events().unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.h"), b"whole").unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.h"), format!("{dir}/full.bin.crdownload")).unwrap();
        std::fs::rename(format!("{dir}/full.bin.crdownload"), format!("{dir}/full.bin")).unwrap();
        assert_eq!(
            downloads.events(),
            Err(format!("downloads: more than {MAX_TRACKED} reservations no longer followed"))
        );
    }

    /// A download discarded already (refused, an earlier lease's) and found again by its final name after lost events
    /// is removed when its rename is handled, never streamed again as a new one.
    #[test]
    fn a_discarded_download_found_after_lost_events_stays_discarded() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::write(format!("{dir}/.org.chromium.Chromium.d"), b"refused").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.d"), format!("{dir}/refused.bin.crdownload")).unwrap();
        downloads.events().unwrap();
        let i = downloads.by_name(c"refused.bin.crdownload").unwrap();
        downloads.tracked[i].phase = Phase::Discarding;
        std::fs::rename(format!("{dir}/refused.bin.crdownload"), format!("{dir}/refused.bin")).unwrap();
        downloads.overflowed().unwrap();
        downloads.events().unwrap();
        assert!(!downloads.tracked.iter().any(|t| matches!(t.phase, Phase::Streaming(_))), "streamed again");
        assert!(!std::path::Path::new(&format!("{dir}/refused.bin")).exists(), "removed once complete");

        // Its last rename lost with the rest: recovery itself removes it.
        std::fs::write(format!("{dir}/.org.chromium.Chromium.e"), b"refused too").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.e"), format!("{dir}/lost.bin.crdownload")).unwrap();
        downloads.events().unwrap();
        let i = downloads.by_name(c"lost.bin.crdownload").unwrap();
        downloads.tracked[i].phase = Phase::Discarding;
        std::fs::rename(format!("{dir}/lost.bin.crdownload"), format!("{dir}/lost.bin")).unwrap();
        // So is one whose own name ends as an in-progress one would.
        std::fs::write(format!("{dir}/.org.chromium.Chromium.f"), b"refused, oddly named").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.f"), format!("{dir}/odd.crdownload.crdownload")).unwrap();
        downloads.events().unwrap();
        let i = downloads.by_name(c"odd.crdownload.crdownload").unwrap();
        downloads.tracked[i].phase = Phase::Discarding;
        std::fs::rename(format!("{dir}/odd.crdownload.crdownload"), format!("{dir}/odd.crdownload")).unwrap();
        downloads.overflowed().unwrap();
        assert!(!std::path::Path::new(&format!("{dir}/lost.bin")).exists(), "removed by recovery");
        assert!(!std::path::Path::new(&format!("{dir}/odd.crdownload")).exists(), "removed by recovery too");
        assert!(downloads.reserved.is_empty(), "no date left for a later download of those names");
    }

    /// A download moved out of this directory before it was complete fails once its move could not still name it
    /// again: its writer's close would never be seen here.
    #[test]
    fn a_download_moved_out_before_it_was_complete_fails() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::create_dir(format!("{dir}/elsewhere")).unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.m"), b"partial").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.m"), format!("{dir}/moved.bin.crdownload")).unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/moved.bin.crdownload"), format!("{dir}/elsewhere/moved.bin.crdownload"))
            .unwrap();
        downloads.events().unwrap();
        downloads.tick().unwrap();
        let i = downloads.tracked.iter().position(|t| matches!(t.phase, Phase::Streaming(_))).unwrap();
        downloads.tracked[i].unnamed = Instant::now().checked_sub(TEMPORARY_FOR);
        downloads.tick().unwrap();
        assert!(!downloads.tracked.iter().any(|t| matches!(t.phase, Phase::Streaming(_))), "it failed");
    }

    /// A deleted file holds no place a newer file needs, even before the next tick lets go of it.
    #[test]
    fn a_deleted_file_makes_room_at_once() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        for n in 0..MAX_TRACKED {
            std::fs::write(format!("{dir}/{n}.pdf"), b"").unwrap();
        }
        downloads.events().unwrap();
        std::fs::remove_file(format!("{dir}/0.pdf")).unwrap();
        std::fs::write(format!("{dir}/newer.pdf"), b"").unwrap();
        downloads.events().unwrap();
        assert!(downloads.by_name(c"newer.pdf").is_some());
    }

    /// A temporary file renamed over its `.crdownload` reservation before either creation was handled is streamed as
    /// it is written, as any download is.
    #[test]
    fn a_download_renamed_before_its_creation_was_handled_still_streams() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        std::fs::write(format!("{dir}/fast.bin.crdownload"), b"").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.f"), b"partial").unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.f"), format!("{dir}/fast.bin.crdownload")).unwrap();
        downloads.events().unwrap();
        assert!(
            downloads.tracked.iter().any(|t| matches!(&t.phase, Phase::Streaming(s) if s.shown == "fast.bin")),
            "streamed while it is written"
        );
    }

    /// A reservation a save replaces dates it without taking another's record's place, however many are kept, and
    /// even when its name holds nothing any more by then.
    #[test]
    fn a_save_replacing_its_reservation_forgets_no_other_s_date() {
        let scratch = crate::Scratch::new("downloads");
        let dir = scratch.path();
        let mut downloads = watched(dir);
        for n in 0..MAX_TRACKED {
            downloads.reserved.insert(CString::new(format!("old {n}.pdf")).unwrap(), Instant::now());
        }
        std::fs::write(format!("{dir}/new.pdf"), b"").unwrap();
        std::fs::write(format!("{dir}/moved on.pdf"), b"").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.a"), b"a save").unwrap();
        std::fs::write(format!("{dir}/.org.chromium.Chromium.b"), b"another").unwrap();
        downloads.events().unwrap();
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.a"), format!("{dir}/new.pdf")).unwrap();
        // One whose name holds nothing any more once its move is handled.
        std::fs::rename(format!("{dir}/.org.chromium.Chromium.b"), format!("{dir}/moved on.pdf")).unwrap();
        std::fs::remove_file(format!("{dir}/moved on.pdf")).unwrap();
        downloads.events().unwrap();
        assert_eq!(downloads.reserved.len(), MAX_TRACKED, "no record made room");
    }

    #[test]
    fn a_saved_page_is_whole_only_once_its_closing_boundary_is_written() {
        let page = "From: <Saved by Blink>\r\nContent-Type: multipart/related;\r\n\ttype=\"text/html\";\r\n\
            \tboundary=\"----MultipartBoundary--x1----\"\r\n\r\n------MultipartBoundary--x1----\r\n\
            Content-Type: text/html\r\n\r\n<p>hello</p>\r\n";
        let whole = format!("{page}------MultipartBoundary--x1------\r\n");
        // A title is copied into Subject: one naming a boundary of its own changes nothing.
        let titled =
            page.replace("From: <Saved by Blink>\r\n", "From: <Saved by Blink>\r\nSubject: a boundary=\"evil\"\r\n");
        let whole_titled = format!("{titled}------MultipartBoundary--x1------\r\n");
        let cut_titled = format!("{titled}--evil--\r\n");
        let cases = [
            (whole.as_str(), true),
            (whole_titled.as_str(), true),
            (page, false),
            (cut_titled.as_str(), false),
            ("", false),
            ("------MultipartBoundary--x1------", false),
            // The closing delimiter must be a line of its own.
            (&*format!("{page}x------MultipartBoundary--x1------"), false),
        ];
        for (i, (text, expected)) in cases.into_iter().enumerate() {
            let path = std::env::temp_dir().join(format!("mhtml-{}-{i}", std::process::id()));
            std::fs::write(&path, text).unwrap();
            assert_eq!(whole_mhtml(&File::open(&path).unwrap()), expected, "{text:?}");
            std::fs::remove_file(path).unwrap();
        }
    }
}
