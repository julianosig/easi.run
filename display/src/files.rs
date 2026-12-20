//! Files between the person and the browser, over `easi_files_v1` (protocol/wayland/easi-files-v1.xml).
//!
//! Only the browser container's launcher binds the global, once per display, before it starts Chromium; the agent's
//! socket never offers it. Files move as descriptors, so the display never opens a path the browser can write. A
//! download streams in on a Unix stream socket the launcher writes as Chromium writes the file; the display only ever
//! reads it with `MSG_DONTWAIT` (a flag of the call, not of the shared description, so the launcher cannot make the
//! compositor block), holds at most one piece of it, and reads only as far as its receiver granted credit: the
//! person's own browser, through the admin application's download endpoint, at their own pace. A download belongs to the
//! control lease it started in, as the launcher dates it: the person holding control then, at that lease epoch, or the
//! agent while nobody did. It is offered to nobody else, and ends with that lease, received or not: what the agent's
//! work started never reaches a person who takes control after it.

use std::collections::HashMap;
use std::os::fd::{AsFd, OwnedFd};
use std::time::{Duration, Instant};

use calloop::generic::Generic;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{Interest, Mode, PostAction};

use display_protocol::frame::PAGE_OPEN_WAIT;
use display_protocol::{FILE_CHUNK, FILE_WINDOW, MAX_FILE_NAME, Message};
use smithay::wayland::{Dispatch2, GlobalDispatch2};
use wayland_server::{Client, DataInit, DisplayHandle, New, Resource};

use crate::state::{ClientKind, Data, State, client_kind};
use crate::stream::Viewers;

pub mod protocol {
    #![allow(missing_docs, clippy::all, unused_imports, non_upper_case_globals, non_camel_case_types)]
    use wayland_server;
    use wayland_server::protocol::*;
    pub mod __interfaces {
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("../protocol/wayland/easi-files-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_server_code!("../protocol/wayland/easi-files-v1.xml");
}

use protocol::easi_files_v1::{self, EasiFilesV1};

/// Downloads known at once (see [`display_protocol::MAX_DOWNLOADS`]).
const MAX_STREAMS: usize = display_protocol::MAX_DOWNLOADS;
/// How often a download being received is read again while it waits on what no event announces (room in its viewer's
/// queue, the launcher's end_download). One out of credit waits for credit, one whose source has nothing yet for its
/// socket.
const PUMP: Duration = Duration::from_millis(2);
/// A receiver that takes nothing for this long (no credit granted, no piece accepted) while its download waits on it
/// has abandoned it. A download whose source is slow waits on nobody, however long it takes.
const NO_CREDIT_FOR: Duration = Duration::from_secs(120);
/// How long after the socket closed the launcher's end_download may take.
const END_WITHIN: Duration = Duration::from_secs(10);

pub struct FilesGlobal;

/// The control lease a download belongs to: the person's connection holding control (none while the agent has it),
/// and the lease epoch.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Owner {
    holder: Option<u64>,
    epoch: u32,
}

/// The lease now. The agent's is one lease whatever its epoch: the admin grants it its own epoch at the start, and
/// what the agent's work began is the agent's until a person takes control (which ends it).
fn lease_now(state: &State) -> Owner {
    Owner { holder: state.lease.holder, epoch: if state.lease.holder.is_some() { state.lease.epoch } else { 0 } }
}

/// Whether a download of the browser that began at `began` is the current lease's (a person's or the agent's). It
/// began in that lease; and a person's began after they first acted in it (see [`person_acted`]): the browser starts
/// writing a download only once its response began, which can be long after the click that asked for it, so one that
/// comes before the person did anything is the previous holder's (most often the agent's) and is nobody's now.
fn belongs(files: &Files, began: Duration) -> bool {
    files.lease_since.is_none_or(|since| since <= began)
        && (files.lease.holder.is_none() || files.acted.is_some_and(|acted| acted <= began))
}

/// The person holding control pressed a key or a button, pasted or dropped: downloads that begin from now on may be
/// theirs.
pub fn person_acted(state: &mut State) {
    state.files.acted.get_or_insert_with(crate::monotonic);
}

/// A download: the socket it comes from, and how far the person received it.
struct Stream {
    /// The launcher's id for it (none for a recording, which the display itself writes), and the person's.
    id: Option<u32>,
    file: u32,
    /// The lease it belongs to, from its start: offered and given to nobody else, and gone with it.
    owner: Owner,
    name: String,
    /// The size it was offered with, which it must have.
    offered: Option<u64>,
    /// Whom its last offer was queued for (a connection and the lease epoch): who hears it is gone, unless a reader.
    offered_to: Option<(u64, u32)>,
    socket: crate::relay::Held,
    /// Bytes read from the socket and not sent yet: less than one piece.
    piece: Vec<u8>,
    /// Bytes sent, and the most the receiver allows ([`FILE_WINDOW`] past what it consumed).
    sent: u64,
    credit: u64,
    /// The connection and lease epoch receiving it, once one started.
    reader: Option<(u64, u32)>,
    /// Since when it has waited on its receiver: for credit, or for the viewer's queue to take a piece.
    waiting: Option<Instant>,
    /// When the socket closed, and the size the launcher announced.
    closed: Option<Instant>,
    size: Option<u64>,
    /// Its socket watched for data, while its source has none yet and the receiver has credit for more.
    watch: Option<Watch>,
}

impl Stream {
    fn new(id: Option<u32>, file: u32, owner: Owner, name: String, offered: Option<u64>, socket: OwnedFd) -> Stream {
        Stream {
            id,
            file,
            owner,
            name,
            offered,
            offered_to: None,
            socket: crate::relay::Held::new(socket),
            piece: Vec::with_capacity(FILE_CHUNK),
            sent: 0,
            credit: 0,
            reader: None,
            waiting: None,
            closed: None,
            size: None,
            watch: None,
        }
    }
}

/// A readiness source on a descriptor (a download's socket, an upload's pipe), removed when this goes.
pub struct Watch {
    handle: calloop::LoopHandle<'static, Data>,
    token: calloop::RegistrationToken,
}

impl Watch {
    pub fn new(handle: &calloop::LoopHandle<'static, Data>, token: calloop::RegistrationToken) -> Watch {
        Watch { handle: handle.clone(), token }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.handle.remove(self.token);
    }
}

#[derive(Default)]
pub struct Files {
    /// The connection whose script the launcher was last given (see [`script`]), until it is given up.
    script: Option<u64>,
    /// The connection of the navigation the launcher was last given, until it is given up.
    navigation: Option<u64>,
    /// The connection of the passkey the launcher was last given, until it is taken out.
    passkey: Option<u64>,
    /// The launcher bound the global; nobody else may.
    bound: bool,
    /// The launcher's object, while it is connected.
    pub launcher: Option<EasiFilesV1>,
    /// The browser's process as the launcher said it at its last launch, in the PID namespace the agent's driver
    /// shares: what the admin fills a listed window with when the driver found it no process (see `inject`'s `w`).
    pub browser: Option<u32>,
    streams: Vec<Stream>,
    next_file: u32,
    /// The launcher's dating of the download it announces next (`download_began`): its id, and when it began.
    began: Option<(u32, Duration)>,
    /// The lease files go to (see [`lease_now`]), when it began (none: when the display started), and when the person
    /// holding it first acted (see [`person_acted`]), all on the monotonic clock ([`crate::monotonic`]).
    lease: Owner,
    lease_since: Option<Duration>,
    acted: Option<Duration>,
    /// Pages the launcher was asked to open and has not answered for, by the display's own number for them: the
    /// connection and the admin's request number to answer, and when they were asked.
    opening: HashMap<u32, Opening>,
    next_open: u32,
    /// The timer reading downloads, while any is being received, and whether it only waits out a receiver's
    /// [`NO_CREDIT_FOR`] (every download being received is out of credit, so only credit can move one).
    pump: Option<(calloop::RegistrationToken, bool)>,
}

impl GlobalDispatch2<EasiFilesV1, State> for FilesGlobal {
    fn bind(
        &self,
        state: &mut State,
        _handle: &DisplayHandle,
        _client: &Client,
        resource: New<EasiFilesV1>,
        data_init: &mut DataInit<'_, State>,
    ) {
        let files = data_init.init(resource, FilesGlobal);
        if std::mem::replace(&mut state.files.bound, true) {
            files.post_error(0u32, "easi_files_v1 is bound once, by the browser's launcher");
            return;
        }
        state.files.launcher = Some(files);
    }

    fn can_view(&self, client: &Client) -> bool {
        client_kind(client) == Some(ClientKind::Browser)
    }
}

impl Dispatch2<EasiFilesV1, State> for FilesGlobal {
    fn request(
        &self,
        state: &mut State,
        _client: &Client,
        files: &EasiFilesV1,
        request: easi_files_v1::Request,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, State>,
    ) {
        match request {
            easi_files_v1::Request::StartDownload { id, data, name, known, size_hi, size_lo } => {
                match stream_socket(&data) {
                    Ok(()) if state.files.streams.iter().any(|s| s.id == Some(id)) => {
                        files.post_error(0u32, "a download id used twice")
                    }
                    Ok(()) => {
                        let size = (known != 0).then_some(u64::from(size_hi) << 32 | u64::from(size_lo));
                        // Dated by the launcher right before (`download_began`): one announced late is its lease's. A
                        // launcher older than the dating can only be taken at its word that it begins now.
                        let began = match state.files.began.take() {
                            _ if files.version() < easi_files_v1::REQ_DOWNLOAD_BEGAN_SINCE => Some(crate::monotonic()),
                            Some((dated, began)) if dated == id => Some(began),
                            _ => None,
                        };
                        if !began.is_some_and(|began| belongs(&state.files, began)) {
                            tracing::info!("a download that is not the current control lease's; refused");
                            files.stop_download(id);
                        } else if keep(state, Some(id), data, sanitized(&name), size).is_none() {
                            files.stop_download(id);
                        }
                    }
                    Err(why) => files.post_error(0u32, format!("a refused download: {why}")),
                }
            }
            easi_files_v1::Request::DownloadBegan { id, nanos_hi, nanos_lo } => {
                // On the monotonic clock the display reads too.
                let began = Duration::from_nanos(u64::from(nanos_hi) << 32 | u64::from(nanos_lo));
                state.files.began = Some((id, began));
            }
            easi_files_v1::Request::EndDownload { id, size_hi, size_lo } => {
                if let Some(stream) = state.files.streams.iter_mut().find(|s| s.id == Some(id)) {
                    stream.size = Some(u64::from(size_hi) << 32 | u64::from(size_lo));
                }
            }
            easi_files_v1::Request::FailDownload { id } => {
                if let Some(index) = state.files.streams.iter().position(|s| s.id == Some(id)) {
                    gone(state, index, false);
                }
            }
            easi_files_v1::Request::OpenChooser { chooser, multiple } => {
                crate::uploads::open_chooser(state, chooser, multiple != 0)
            }
            easi_files_v1::Request::CloseChooser { chooser } => crate::uploads::close_chooser(state, chooser),
            easi_files_v1::Request::Stored { upload, path } => crate::uploads::stored(state, upload, path),
            easi_files_v1::Request::Failed { upload } => crate::uploads::failed(state, upload),
            easi_files_v1::Request::PageOpened { request, opened } => {
                if let Some(o) = state.files.opening.remove(&request) {
                    answer_open(state, o.conn, o.request, opened != 0);
                }
            }
            // Told on the agent's files link, whoever holds control: the agent hears of it at its next call.
            easi_files_v1::Request::TabRefused { limit } => {
                if let Some(conn) = state.lease.files {
                    let limit = u16::try_from(limit).unwrap_or(u16::MAX);
                    state.hub.viewers.send_link_notice_to(conn, &display_protocol::frame::Link::TabRefused { limit });
                }
            }
            // As a tab refused is: on the agent's files link, whoever holds control.
            easi_files_v1::Request::TabCrashed { memory } => {
                if let Some(conn) = state.lease.files {
                    let crashed = display_protocol::frame::Link::TabCrashed { memory: memory != 0 };
                    state.hub.viewers.send_link_notice_to(conn, &crashed);
                }
            }
            easi_files_v1::Request::BrowserStarted { pid } => state.files.browser = Some(pid).filter(|&pid| pid > 0),
            easi_files_v1::Request::Settled { serial } => crate::input::settled(state, serial),
            easi_files_v1::Request::Aimed { serial, hit } => crate::pace::aimed(state, serial, hit != 0),
            easi_files_v1::Request::Destroy => {}
        }
    }

    fn destroyed(&self, state: &mut State, _client: wayland_server::backend::ClientId, files: &EasiFilesV1) {
        if state.files.launcher.as_ref() == Some(files) {
            state.files.launcher = None;
            state.files.browser = None;
            for (_, o) in std::mem::take(&mut state.files.opening) {
                answer_open(state, o.conn, o.request, false);
            }
            while !state.files.streams.is_empty() {
                gone(state, 0, false);
            }
            crate::uploads::lease_changed(state);
        }
    }
}

/// A download's descriptor must be a Unix stream socket: read only with `MSG_DONTWAIT`, it can never block the
/// compositor, whatever flags the launcher sets on its side.
fn stream_socket(fd: &OwnedFd) -> Result<(), &'static str> {
    use rustix::fs::FileType;
    let stat = rustix::fs::fstat(fd.as_fd()).map_err(|_| "fstat")?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Socket {
        return Err("not a socket");
    }
    if rustix::net::sockopt::socket_type(fd.as_fd()).map_err(|_| "socket type")? != rustix::net::SocketType::STREAM {
        return Err("not a stream socket");
    }
    let address = rustix::net::getsockname(fd.as_fd()).map_err(|_| "socket address")?;
    if address.address_family() != rustix::net::AddressFamily::UNIX {
        return Err("not a Unix socket");
    }
    Ok(())
}

/// A name the person's browser can save under: no path separators or control characters, at most [`MAX_FILE_NAME`]
/// bytes, never empty or a dot name.
pub fn sanitized(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        let c = if c.is_control() || matches!(c, '/' | '\\') { '_' } else { c };
        if out.len() + c.len_utf8() > MAX_FILE_NAME {
            break;
        }
        out.push(c);
    }
    let out = out.trim().trim_start_matches('.').to_owned();
    if out.is_empty() { "download".to_owned() } else { out }
}

/// Keeps a new download of the current lease, making room by dropping the oldest one nobody receives, and offers it to
/// where files go now; its file number, or none when there is no room.
fn keep(state: &mut State, id: Option<u32>, socket: OwnedFd, name: String, size: Option<u64>) -> Option<u32> {
    // The oldest one nobody receives makes room, once this one is offered.
    let full = state.files.streams.len() >= MAX_STREAMS;
    let oldest = state.files.streams.iter().position(|s| s.reader.is_none());
    if full && oldest.is_none() {
        tracing::info!("no room for a download while others are being received; refused");
        return None;
    }
    let file = state.files.next_file.wrapping_add(1).max(1);
    let mut stream = Stream::new(id, file, lease_now(state), name, size, socket);
    // The agent's, while its files link is not up yet, is offered to it once it is (see [`offer_waiting`]). An offer
    // dropped (the receiver's queue is full) would leave it to nobody: it is refused instead, and nothing made room.
    if let Some(to) = state.lease.current() {
        if !offer(state, to, &stream) {
            tracing::info!("a download's offer could not be queued; refused");
            return None;
        }
        stream.offered_to = Some(to);
    }
    if full && let Some(oldest) = oldest {
        gone(state, oldest, true);
    }
    state.files.next_file = file;
    state.files.streams.push(stream);
    Some(file)
}

/// A recording's download: the display writes it into `socket` as it is made (its size is known only at the end, given
/// by [`end_recording`]). Its file number, or none when there is no room.
pub fn start_recording(state: &mut State, socket: OwnedFd, name: String) -> Option<u32> {
    keep(state, None, socket, name, None)
}

/// The recording `file` was written whole: `size` bytes.
pub fn end_recording(state: &mut State, file: u32, size: u64) {
    if let Some(stream) = state.files.streams.iter_mut().find(|s| s.file == file && s.id.is_none()) {
        stream.size = Some(size);
        pump_soon(state);
    }
}

/// The recording `file` failed: its download goes.
pub fn fail_recording(state: &mut State, file: u32) {
    if let Some(index) = state.files.streams.iter().position(|s| s.file == file && s.id.is_none()) {
        gone(state, index, false);
    }
}

/// Ends the download at `index`: whoever lists it (its receiver, or else whom it was last offered to) is told it is
/// gone, and the launcher (unless it said so itself) that the display reads no more of it.
fn gone(state: &mut State, index: usize, tell_launcher: bool) {
    let stream = state.files.streams.remove(index);
    if tell_launcher && let (Some(launcher), Some(id)) = (&state.files.launcher, stream.id) {
        launcher.stop_download(id);
    }
    tell_gone(&state.hub.viewers, stream.reader.or(stream.offered_to), stream.file);
    // A recording whose download went (cancelled, unread, the lease moved) cannot go on.
    if stream.id.is_none() {
        crate::recording::download_gone(state, stream.file);
    }
}

/// Tells that `file` is gone to `to`, its receiver or else whom it was offered to: as an end, never dropped nor a
/// reason to disconnect it, since whoever lists it waits on it (a receiver that consumed all it was sent asks for
/// nothing more). Each follows an offer that was queued, or answers a first read the viewer sent of one already gone,
/// so there are never more of them than offers and reads.
fn tell_gone(viewers: &Viewers, to: Option<(u64, u32)>, file: u32) {
    if let Some((conn, lease_epoch)) = to {
        viewers.send_end_to(conn, &Message::FileGone { lease_epoch, file });
    }
}

/// The lease moved, or the agent's files link went: recordings end, whoever was reading them (they hold the previous
/// holder's screen, camera and microphone); so do the downloads of an earlier lease, received or not, and those being
/// received where files no longer go; what is left is offered to where files go now.
pub fn lease_changed(state: &mut State) {
    let now = lease_now(state);
    let files = &mut state.files;
    if files.lease != now {
        files.lease = now;
        files.lease_since = Some(crate::monotonic());
        files.acted = None;
    }
    // Pages asked for by the previous holder: not theirs to open any more (the launcher's late answers find nothing).
    for (_, o) in std::mem::take(&mut state.files.opening) {
        answer_open(state, o.conn, o.request, false);
    }
    let current = state.lease.current();
    while let Some(index) = state
        .files
        .streams
        .iter()
        .position(|s| s.id.is_none() || s.owner != now || s.reader.is_some_and(|r| Some(r) != current))
    {
        gone(state, index, true);
    }
    offer_waiting(state);
}

/// Offers every download of the lease nobody receives yet to where files go now (see `Lease::current`).
pub fn offer_waiting(state: &mut State) {
    let now = lease_now(state);
    let Some(to) = state.lease.current() else { return };
    let mut unoffered = Vec::new();
    for index in 0..state.files.streams.len() {
        let stream = &state.files.streams[index];
        if stream.reader.is_some() || stream.owner != now {
            continue;
        }
        if offer(state, to, stream) {
            state.files.streams[index].offered_to = Some(to);
        } else {
            unoffered.push(stream.file);
        }
    }
    // One whose offer could not be queued would be left to nobody: it goes (told only to whom an earlier offer went).
    for file in unoffered {
        if let Some(index) = state.files.streams.iter().position(|s| s.file == file) {
            gone(state, index, true);
        }
    }
}

/// Offers `stream` to `to` (a connection and the lease epoch); false when the offer could not be queued (the
/// receiver's queue is full).
fn offer(state: &State, (conn, lease_epoch): (u64, u32), stream: &Stream) -> bool {
    let offer = Message::FileOffer { lease_epoch, file: stream.file, size: stream.offered, name: stream.name.clone() };
    state.hub.viewers.send_notice_to(conn, &offer)
}

/// Pages waiting for the launcher at once; one waiting past [`PAGE_OPEN_WAIT`] is answered as not opened.
const MAX_OPENING: usize = 4;

pub struct Opening {
    conn: u64,
    request: u32,
    at: Instant,
}

/// The admin asks about the page's structure, on connection `conn`, for the agent: the launcher answers on a pipe of its
/// own, read on a thread of its own, so a page that takes its time holds up nothing here. No launcher, no answer in time,
/// or more than a link carries, is an empty answer.
pub fn inspect(state: &mut State, conn: u64, query: String) {
    let viewers = state.hub.viewers.clone();
    let answer = move |answer: String| {
        viewers.send_link_to(conn, &display_protocol::frame::Link::Inspected { answer });
    };
    let (Some(launcher), Ok((read, write))) =
        (&state.files.launcher, rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC))
    else {
        return answer(String::new());
    };
    // Only this end: the reader gives up in time, and the launcher's writes wait for it, an answer being more than a pipe holds.
    let nonblocking =
        rustix::fs::fcntl_getfl(&read).and_then(|f| rustix::fs::fcntl_setfl(&read, f | rustix::fs::OFlags::NONBLOCK));
    if nonblocking.is_err() {
        return answer(String::new());
    }
    launcher.inspect(query, write.as_fd());
    drop(write);
    let reading = std::thread::Builder::new().name("inspect".into()).spawn(move || {
        use display_protocol::frame::{INSPECT_WAIT, MAX_INSPECTION};
        answer(read_answer(&read, INSPECT_WAIT, MAX_INSPECTION).unwrap_or_default())
    });
    if let Err(e) = reading {
        tracing::warn!(%e, "no thread to read the page's answer");
    }
}

/// The admin asks, on connection `conn`, that `javascript` run on the page shown, for the agent of a session with
/// Developer tools: the launcher, which runs it in no other session, reads it from a sealed file and answers on a pipe
/// of its own, read on a thread of its own. No launcher (or one from before it took scripts) is an empty answer at
/// once. Once the launcher has the script, an answer goes to the admin only when the launcher closed that pipe (with
/// its answer, or with none: it then holds the script no more, see `stop_script`): a launcher that says nothing in
/// time is told to give the script up, and if it never closes the pipe, the admin is told nothing, and so never takes
/// the script as given up.
pub fn script(
    state: &mut State,
    conn: u64,
    javascript: String,
    events: calloop::channel::Sender<crate::stream::Event>,
) {
    use display_protocol::frame::{Link, MAX_SCRIPTED, SCRIPT_WAIT};
    let viewers = state.hub.viewers.clone();
    let answer = move |answer: String| {
        viewers.send_link_to(conn, &Link::Scripted { answer });
    };
    let launcher = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= SCRIPT_SINCE);
    let (Some(launcher), Ok((read, write)), Some(file)) =
        (launcher, rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC), sealed(javascript.as_bytes()))
    else {
        return answer(String::new());
    };
    let nonblocking =
        rustix::fs::fcntl_getfl(&read).and_then(|f| rustix::fs::fcntl_setfl(&read, f | rustix::fs::OFlags::NONBLOCK));
    if nonblocking.is_err() {
        return answer(String::new());
    }
    launcher.run_script(file.as_fd(), write.as_fd());
    state.files.script = Some(conn);
    drop(write);
    let reading = std::thread::Builder::new().name("script".into()).spawn(move || {
        if let Some(said) = read_answer(&read, SCRIPT_WAIT, MAX_SCRIPTED) {
            return answer(said);
        }
        let _ = events.send(crate::stream::Event::ScriptStop { conn });
        if read_answer(&read, SCRIPT_GIVEN_UP, MAX_SCRIPTED).is_some() {
            answer(String::new());
        }
    });
    if let Err(e) = reading {
        tracing::warn!(%e, "no thread to read the script's answer");
    }
}

/// The admin gives up the script it sent on `conn`, or `conn` closed: if that is the script the launcher was last
/// given, the launcher is told to give it up, which closes its answer (the admin then hears an empty one). A script
/// of another connection is left alone.
pub fn stop_script(state: &mut State, conn: u64) {
    if state.files.script != Some(conn) {
        return;
    }
    state.files.script = None;
    if let Some(launcher) = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= SCRIPT_SINCE) {
        launcher.stop_script();
    }
}

/// The admin asks, on connection `conn`, that the page shown go to an address and be read there (`request`, as the
/// launcher's `navigate` takes it), for the agent: the launcher answers on a pipe of its own, read on a thread of
/// its own. No launcher yet is answered at once as starting, and one from before it navigated as unsupported: never
/// as a reading of the page that shows. A launcher that says nothing in time is told to give the navigation up, and what it writes
/// then (how far the navigation got) is the answer; if it never closes the pipe, the admin is told nothing, and so
/// never takes the navigation as given up.
pub fn navigate(state: &mut State, conn: u64, request: String, events: calloop::channel::Sender<crate::stream::Event>) {
    use display_protocol::frame::{Link, MAX_NAVIGATED, NAVIGATE_WAIT};
    let viewers = state.hub.viewers.clone();
    let answer = move |answer: String| {
        viewers.send_link_to(conn, &Link::Navigated { answer });
    };
    // No launcher yet (the browser is starting): said, so the admin asks again; one from before it navigated never
    // will.
    let Some(launcher) = state.files.launcher.as_ref() else {
        return answer(r#"{"navigation":{"outcome":"starting","began":false}}"#.to_owned());
    };
    if launcher.version() < NAVIGATE_SINCE {
        return answer(r#"{"navigation":{"outcome":"unsupported","began":false}}"#.to_owned());
    }
    let Ok((read, write)) = rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC) else {
        return answer(String::new());
    };
    let nonblocking =
        rustix::fs::fcntl_getfl(&read).and_then(|f| rustix::fs::fcntl_setfl(&read, f | rustix::fs::OFlags::NONBLOCK));
    if nonblocking.is_err() {
        return answer(String::new());
    }
    launcher.navigate(request, write.as_fd());
    state.files.navigation = Some(conn);
    drop(write);
    let reading = std::thread::Builder::new().name("navigate".into()).spawn(move || {
        if let Some(said) = read_answer(&read, NAVIGATE_WAIT, MAX_NAVIGATED) {
            return answer(said);
        }
        let _ = events.send(crate::stream::Event::NavigateStop { conn });
        if let Some(said) = read_answer(&read, SCRIPT_GIVEN_UP, MAX_NAVIGATED) {
            answer(said);
        }
    });
    if let Err(e) = reading {
        tracing::warn!(%e, "no thread to read the navigation's answer");
    }
}

/// The admin gives up the navigation it asked for on `conn`, or `conn` closed: if that is the navigation the
/// launcher was last given, the launcher is told to give it up, which closes its answer. One of another connection is
/// left alone.
pub fn stop_navigate(state: &mut State, conn: u64) {
    if state.files.navigation != Some(conn) {
        return;
    }
    state.files.navigation = None;
    if let Some(launcher) = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= NAVIGATE_SINCE) {
        launcher.stop_navigate();
    }
}

/// The admin asks, on connection `conn`, that a passkey be put in the page shown (`request`, as the launcher's
/// `Pages::passkey` takes it, the passkey's private key among it), for the agent: the launcher reads it from a sealed
/// file and answers two lines on a pipe of its own, read on a thread of its own: the first (in, or why not) goes to
/// the admin as `PasskeyArmed`, the last (out again, and how it went) as `PasskeyEnded`, once the launcher closed the
/// pipe. A launcher from before passkeys is refused at once, nothing put in. Past the passkey's time the launcher is
/// told to take it out, and what it then says is the last word; if it never closes the pipe, the admin hears no last
/// word, and so never takes the passkey as out.
pub fn passkey(state: &mut State, conn: u64, request: String, events: calloop::channel::Sender<crate::stream::Event>) {
    use display_protocol::frame::{Link, MAX_PASSKEY, PASSKEY_ARM_WAIT, PASSKEY_CLEANUP, PASSKEY_LIFE, Sealed};
    let viewers = state.hub.viewers.clone();
    let say = move |armed: Option<String>, ended: Option<String>| {
        if let Some(answer) = armed {
            viewers.send_link_to(conn, &Link::PasskeyArmed { answer });
        }
        if let Some(answer) = ended {
            viewers.send_link_to(conn, &Link::PasskeyEnded { answer: Sealed(answer) });
        }
    };
    // Refused before the launcher had it: nothing was put in.
    let refused = |why: &'static str| {
        (
            format!(r#"{{"armed":false,"error":"{why}"}}"#),
            format!(r#"{{"outcome":"{why}","count":null,"cleanup":"done"}}"#),
        )
    };
    // The launcher has not said its last word of an earlier one (its connection may be gone): that one keeps the
    // way to take it out, and no other goes in.
    if state.files.passkey.is_some() {
        let (armed, ended) = refused("busy");
        return say(Some(armed), Some(ended));
    }
    let launcher = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= PASSKEY_SINCE);
    let Some(launcher) = launcher else {
        let (armed, ended) = refused("unsupported");
        return say(Some(armed), Some(ended));
    };
    let (Ok((read, write)), Some(file)) =
        (rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC), sealed(request.as_bytes()))
    else {
        let (armed, ended) = refused("display");
        return say(Some(armed), Some(ended));
    };
    drop(request);
    let nonblocking =
        rustix::fs::fcntl_getfl(&read).and_then(|f| rustix::fs::fcntl_setfl(&read, f | rustix::fs::OFlags::NONBLOCK));
    if nonblocking.is_err() {
        let (armed, ended) = refused("display");
        return say(Some(armed), Some(ended));
    }
    launcher.passkey(file.as_fd(), write.as_fd());
    state.files.passkey = Some(conn);
    drop((write, file));
    let reading = std::thread::Builder::new().name("passkey".into()).spawn(move || {
        let mut words = Lines::new(read, MAX_PASSKEY);
        // Its first word, or none: a pipe closed with nothing on it says the launcher holds nothing.
        match words.next(PASSKEY_ARM_WAIT) {
            Line::Said(armed) => say(Some(armed), None),
            Line::Closed => {
                let _ = events.send(crate::stream::Event::PasskeyDone { conn });
                return say(Some(String::new()), Some(String::new()));
            }
            // No first word in time: taken out, and the first word, which may come then, waited for a little.
            Line::Quiet => {
                let _ = events.send(crate::stream::Event::PasskeyStop { conn });
                if let Line::Said(armed) = words.next(PASSKEY_CLEANUP) {
                    say(Some(armed), None);
                }
            }
            // A first word that could not be read: taken out, and the admin told it did not go in as asked.
            Line::Failed => {
                let _ = events.send(crate::stream::Event::PasskeyStop { conn });
                say(Some(String::new()), None);
            }
        }
        let last = match words.rest(PASSKEY_LIFE + PASSKEY_CLEANUP) {
            Some(last) => Some(last),
            None => {
                let _ = events.send(crate::stream::Event::PasskeyStop { conn });
                words.rest(PASSKEY_CLEANUP)
            }
        };
        // Only the pipe's end says the launcher holds nothing more of it: until then, this connection keeps it.
        if let Some(last) = last {
            let _ = events.send(crate::stream::Event::PasskeyDone { conn });
            say(None, Some(last));
        }
    });
    if let Err(e) = reading {
        tracing::warn!(%e, "no thread to read the passkey's words");
    }
}

/// The admin takes out the passkey it asked for on `conn`, or `conn` closed: if that is the passkey the launcher was
/// last given, the launcher is told to take it out, and its last word follows. One of another connection is left
/// alone. The connection keeps it until the launcher's last word ([`passkey_done`]), so it may ask again.
pub fn stop_passkey(state: &mut State, conn: u64) {
    if state.files.passkey != Some(conn) {
        return;
    }
    if let Some(launcher) = state.files.launcher.as_ref().filter(|launcher| launcher.version() >= PASSKEY_SINCE) {
        launcher.stop_passkey();
    }
}

/// The launcher said its last word of the passkey asked for on `conn`: it holds nothing of it any more.
pub fn passkey_done(state: &mut State, conn: u64) {
    if state.files.passkey == Some(conn) {
        state.files.passkey = None;
    }
}

/// The launcher's first version that takes passkeys.
const PASSKEY_SINCE: u32 = 5;

/// What a passkey's pipe said next.
enum Line {
    Said(String),
    /// The pipe closed before a whole line.
    Closed,
    /// Nothing within the wait.
    Quiet,
    Failed,
}

/// The lines a launcher writes on a pipe whose read end does not block, each at most `most` bytes (a longer one is
/// taken as none, and the pipe as failed).
struct Lines {
    pipe: OwnedFd,
    most: usize,
    held: Vec<u8>,
    closed: bool,
    /// More came than a word may be: the rest is read and dropped, so the pipe's end is still heard.
    long: bool,
}

impl Lines {
    fn new(pipe: OwnedFd, most: usize) -> Lines {
        Lines { pipe, most, held: Vec::new(), closed: false, long: false }
    }

    /// Reads into what it holds until `done` says it has enough, the pipe closes, or `wait` is over: whether it
    /// read without failing.
    fn fill(&mut self, wait: Duration, done: impl Fn(&[u8]) -> bool) -> bool {
        let until = Instant::now() + wait;
        let mut chunk = [0u8; 4096];
        while !self.closed && !done(&self.held) {
            let Some(left) = until.checked_duration_since(Instant::now()) else { return true };
            let mut waiting = [rustix::event::PollFd::new(&self.pipe, rustix::event::PollFlags::IN)];
            let timeout = rustix::event::Timespec::try_from(left).ok();
            if rustix::event::poll(&mut waiting, timeout.as_ref()).is_err() {
                return false;
            }
            match rustix::io::read(&self.pipe, &mut chunk) {
                Ok(0) => self.closed = true,
                Ok(n) if !self.long && self.held.len() + n <= 2 * self.most + 2 => {
                    self.held.extend_from_slice(&chunk[..n])
                }
                Ok(_) => self.long = true,
                Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
                Err(_) => return false,
            }
        }
        true
    }

    /// Its next line, within `wait`.
    fn next(&mut self, wait: Duration) -> Line {
        if !self.fill(wait, |held| held.contains(&b'\n')) || self.long {
            return Line::Failed;
        }
        match self.held.iter().position(|&b| b == b'\n') {
            Some(at) if at <= self.most => {
                let line: Vec<u8> = self.held.drain(..=at).take(at).collect();
                String::from_utf8(line).map_or(Line::Failed, Line::Said)
            }
            // Longer than a word may be: dropped through its end, so the next line is read as it is.
            Some(at) => {
                self.held.drain(..=at);
                Line::Failed
            }
            None if self.closed => Line::Closed,
            None => Line::Quiet,
        }
    }

    /// Everything left once the pipe closed, its last line's end taken off (empty when it is not a word that can be
    /// read: the pipe's end alone still says the launcher holds nothing more); none if it did not close within
    /// `wait`.
    fn rest(&mut self, wait: Duration) -> Option<String> {
        let read = self.fill(wait, |_| false);
        if !self.closed {
            return None;
        }
        let mut rest = std::mem::take(&mut self.held);
        while rest.last() == Some(&b'\n') {
            rest.pop();
        }
        let readable = read && !self.long && rest.len() <= self.most;
        Some(if readable { String::from_utf8(rest).unwrap_or_default() } else { String::new() })
    }
}

/// The launcher's first version that navigates.
const NAVIGATE_SINCE: u32 = 4;

/// How long the launcher has to close a script's answer once it was told to give the script up.
const SCRIPT_GIVEN_UP: Duration = Duration::from_secs(10);

/// The launcher's first version that takes scripts.
const SCRIPT_SINCE: u32 = 3;

/// `bytes` in a file of memory nobody can change after this, for another process to read from its start.
fn sealed(bytes: &[u8]) -> Option<OwnedFd> {
    use rustix::fs::{MemfdFlags, SealFlags};
    let file = rustix::fs::memfd_create("script", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).ok()?;
    let mut written = 0;
    while written < bytes.len() {
        written += rustix::io::write(&file, &bytes[written..]).ok().filter(|n| *n > 0)?;
    }
    rustix::fs::seek(&file, rustix::fs::SeekFrom::Start(0)).ok()?;
    let seals = SealFlags::SHRINK | SealFlags::GROW | SealFlags::WRITE | SealFlags::SEAL;
    rustix::fs::fcntl_add_seals(&file, seals).ok()?;
    Some(file)
}

/// The launcher's answer on `pipe`, whole, once the launcher closed it: empty when it is longer than `most` or not
/// text. None when the launcher did not close the pipe within `wait`, or the pipe could not be read: nothing then
/// says the launcher is done with what it was asked.
fn read_answer(pipe: &impl rustix::fd::AsFd, wait: std::time::Duration, most: usize) -> Option<String> {
    let until = Instant::now() + wait;
    let mut bytes = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    // Past `most`, the rest is read and dropped: only the pipe's end says the launcher is done.
    let mut long = false;
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        let mut waiting = [rustix::event::PollFd::new(pipe, rustix::event::PollFlags::IN)];
        let timeout = rustix::event::Timespec::try_from(left).ok();
        if rustix::event::poll(&mut waiting, timeout.as_ref()).is_err() {
            return None;
        }
        match rustix::io::read(pipe, &mut chunk) {
            Ok(0) if long => return Some(String::new()),
            Ok(0) => return Some(String::from_utf8(bytes).unwrap_or_default()),
            Ok(n) if !long && bytes.len() + n <= most => bytes.extend_from_slice(&chunk[..n]),
            Ok(_) => long = true,
            Err(rustix::io::Errno::AGAIN | rustix::io::Errno::INTR) => {}
            Err(_) => return None,
        }
    }
    None
}

/// The admin asks, on the lease holder's connection `conn` at `lease_epoch`, that the browser open `url` in place of
/// its pages (a demo switch). Answered on that connection with `PageOpened`, now if it cannot go.
pub fn open_page(state: &mut State, conn: u64, lease_epoch: u32, request: u32, url: String) {
    let expired: Vec<u32> =
        state.files.opening.iter().filter(|(_, o)| o.at.elapsed() >= PAGE_OPEN_WAIT).map(|(id, _)| *id).collect();
    for id in expired {
        if let Some(o) = state.files.opening.remove(&id) {
            answer_open(state, o.conn, o.request, false);
        }
    }
    let holder = state.lease.holds(conn, lease_epoch);
    let room = state.files.opening.len() < MAX_OPENING;
    match &state.files.launcher {
        Some(launcher) if holder && room => {
            // The launcher hears the display's own number: requests of different connections never mix up.
            state.files.next_open = state.files.next_open.wrapping_add(1);
            let id = state.files.next_open;
            launcher.open_page(id, url);
            state.files.opening.insert(id, Opening { conn, request, at: Instant::now() });
        }
        _ => answer_open(state, conn, request, false),
    }
}

fn answer_open(state: &State, conn: u64, request: u32, opened: bool) {
    let link = display_protocol::frame::Link::PageOpened { request, opened };
    state.hub.viewers.send_link_to(conn, &link);
}

/// The holder consumed `file` up to `offset` (the lease was already checked): more may be sent.
pub fn read(state: &mut State, conn: u64, file: u32, offset: u64) {
    let epoch = state.lease.epoch;
    // Another's download is one this connection does not know: it is left as it is.
    let now = lease_now(state);
    let Some(index) = state.files.streams.iter().position(|s| s.file == file && s.owner == now) else {
        // Credit for one that ended meanwhile is late: its end (or its failure) is already on its way, and a `FileGone`
        // ahead of it would overtake its last pieces. Only a first read hears it is gone, as an end (see `tell_gone`).
        if offset == 0 {
            tell_gone(&state.hub.viewers, Some((conn, epoch)), file);
        }
        return;
    };
    let stream = &mut state.files.streams[index];
    let first = stream.reader.is_none();
    // Credit only grows, and never past what was sent: the receiver cannot have consumed more.
    let valid = match stream.reader {
        None => offset == 0,
        Some(reader) => reader == (conn, epoch) && offset <= stream.sent && offset + FILE_WINDOW >= stream.credit,
    };
    if !valid {
        gone(state, index, true);
        return;
    }
    stream.reader = Some((conn, epoch));
    stream.credit = offset + FILE_WINDOW;
    stream.waiting = None;
    if first && let (Some(launcher), Some(id)) = (&state.files.launcher, stream.id) {
        launcher.reading(id);
    }
    pump_soon(state);
}

/// The holder no longer wants `file`.
pub fn cancel(state: &mut State, conn: u64, file: u32) {
    let (epoch, now) = (state.lease.epoch, lease_now(state));
    if let Some(index) = state
        .files
        .streams
        .iter()
        .position(|s| s.file == file && s.owner == now && s.reader.is_none_or(|r| r == (conn, epoch)))
    {
        gone(state, index, true);
    }
}

/// Starts the pump timer, unless it is already reading: one that only waits out a deadline gives way to reading now.
fn pump_soon(state: &mut State) {
    match state.files.pump {
        Some((_, false)) => return,
        Some((token, true)) => state.handle.remove(token),
        None => {}
    }
    let timer = state.handle.insert_source(Timer::from_duration(PUMP), |_, _, data: &mut Data| {
        let state = &mut data.state;
        // Reading now: credit granted meanwhile finds the timer running.
        if let Some((_, waiting)) = &mut state.files.pump {
            *waiting = false;
        }
        match pump(state) {
            Some(after) => {
                if let Some((_, waiting)) = &mut state.files.pump {
                    *waiting = after > PUMP;
                }
                TimeoutAction::ToDuration(after)
            }
            None => {
                state.files.pump = None;
                TimeoutAction::Drop
            }
        }
    });
    state.files.pump = timer.ok().map(|token| (token, false));
}

/// What one download needs after it was read.
enum Next {
    /// Nobody receives it yet.
    Unread,
    /// To be read again soon.
    Wait,
    /// Nothing until its source writes more.
    Readable,
    /// Nothing until its receiver grants credit, at most this long.
    Credit(Duration),
    End,
    Fail,
}

/// Sends what every download being received has and may send; how soon to come back while any is still being
/// received.
fn pump(state: &mut State) -> Option<Duration> {
    let mut after: Option<Duration> = None;
    let mut index = 0;
    while index < state.files.streams.len() {
        let wait = match pump_one(state, index) {
            Next::Unread => {
                index += 1;
                continue;
            }
            Next::Readable if watch(state, index) => {
                index += 1;
                continue;
            }
            Next::Wait | Next::Readable => PUMP,
            Next::Credit(left) => left.max(PUMP),
            Next::End => {
                state.files.streams.remove(index);
                continue;
            }
            Next::Fail => {
                gone(state, index, true);
                continue;
            }
        };
        after = Some(after.map_or(wait, |after| after.min(wait)));
        index += 1;
    }
    after
}

/// A download nobody started to read. It waits for the person, unless it is a recording already written whole: the person
/// is waiting on that one, and its download may never start (the browser refused it, or too many are open), so it waits on
/// its receiver only as long as any download does.
fn unread(stream: &mut Stream) -> Next {
    if stream.id.is_some() || stream.size.is_none() {
        return Next::Unread;
    }
    wait_on_receiver(stream).map_or(Next::Fail, Next::Credit)
}

fn pump_one(state: &mut State, index: usize) -> Next {
    let State { files, hub, .. } = state;
    let stream = &mut files.streams[index];
    let Some((conn, lease_epoch)) = stream.reader else { return unread(stream) };
    loop {
        if stream.offered.is_some_and(|size| stream.sent + stream.piece.len() as u64 > size) {
            return Next::Fail;
        }
        // A piece ready goes when the credit and the viewer's bulk budget allow; the last one may be short.
        let full = stream.piece.len() == FILE_CHUNK;
        let ready = full || (stream.closed.is_some() && !stream.piece.is_empty());
        if ready && stream.sent + stream.piece.len() as u64 <= stream.credit {
            // The piece moves into the message, and back when the viewer's queue has no room for it.
            let data = std::mem::take(&mut stream.piece);
            let length = data.len() as u64;
            let message = Message::FileData { lease_epoch, file: stream.file, offset: stream.sent, data };
            if !hub.viewers.send_bulk_to(conn, &message) {
                if let Message::FileData { data, .. } = message {
                    stream.piece = data;
                }
                return wait_on_receiver(stream).map_or(Next::Fail, |_| Next::Wait);
            }
            stream.sent += length;
            stream.waiting = None;
            continue;
        }
        // Out of credit: a piece waits that may not go, or no room is left for one to be read.
        if ready || (stream.closed.is_none() && stream.sent + FILE_CHUNK as u64 > stream.credit) {
            return wait_on_receiver(stream).map_or(Next::Fail, Next::Credit);
        }
        if stream.closed.is_some() {
            break;
        }
        let at = stream.piece.len();
        stream.piece.resize(FILE_CHUNK, 0);
        match rustix::net::recv(&stream.socket, &mut stream.piece[at..], rustix::net::RecvFlags::DONTWAIT) {
            Ok((0, _)) => {
                stream.piece.truncate(at);
                stream.closed = Some(Instant::now());
            }
            Ok((n, _)) => stream.piece.truncate(at + n),
            Err(rustix::io::Errno::AGAIN) => {
                stream.piece.truncate(at);
                return Next::Readable;
            }
            Err(rustix::io::Errno::INTR) => {
                stream.piece.truncate(at);
                break;
            }
            Err(_) => return Next::Fail,
        }
    }
    let Some(closed) = stream.closed else { return Next::Wait };
    if !stream.piece.is_empty() {
        return Next::Wait;
    }
    match stream.size {
        // FileEnd follows the last piece through the same queue, so it cannot overtake it.
        Some(size) if size == stream.sent && stream.offered.is_none_or(|o| o == size) => {
            let end = Message::FileEnd { lease_epoch, file: stream.file, size };
            if hub.viewers.send_bulk_to(conn, &end) {
                Next::End
            } else {
                wait_on_receiver(stream).map_or(Next::Fail, |_| Next::Wait)
            }
        }
        Some(_) => Next::Fail,
        None if closed.elapsed() >= END_WITHIN => Next::Fail,
        None => Next::Wait,
    }
}

/// Watches the socket of the download at `index` for data, which pumps the downloads again: a slow source is not read
/// every [`PUMP`] for nothing while it writes nothing. False when it cannot be watched, so it is read again soon.
fn watch(state: &mut State, index: usize) -> bool {
    let stream = &state.files.streams[index];
    if stream.watch.is_some() {
        return true;
    }
    let file = stream.file;
    let Ok(fd) = rustix::io::fcntl_dupfd_cloexec(&stream.socket, 0) else { return false };
    let source = Generic::new(crate::relay::Held::new(fd), Interest::READ, Mode::Level);
    let token = state.handle.insert_source(source, move |_, _, data: &mut Data| {
        if let Some(stream) = data.state.files.streams.iter_mut().find(|s| s.file == file) {
            stream.watch = None;
        }
        pump_soon(&mut data.state);
        Ok(PostAction::Remove)
    });
    let Ok(token) = token else { return false };
    state.files.streams[index].watch = Some(Watch::new(&state.handle, token));
    true
}

/// The download waits on its receiver: how much longer it may, none once the receiver abandoned it.
fn wait_on_receiver(stream: &mut Stream) -> Option<Duration> {
    let since = *stream.waiting.get_or_insert_with(Instant::now);
    NO_CREDIT_FOR.checked_sub(since.elapsed()).filter(|left| !left.is_zero())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_written_whole_waits_for_its_reader_only_so_long() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut stream = Stream::new(None, 1, Owner { holder: None, epoch: 0 }, "a".into(), None, socket.into());
        assert!(matches!(unread(&mut stream), Next::Unread), "still being written");
        stream.size = Some(10);
        assert!(matches!(unread(&mut stream), Next::Credit(_)), "written: its wait begins");
        stream.waiting = Instant::now().checked_sub(NO_CREDIT_FOR);
        assert!(matches!(unread(&mut stream), Next::Fail), "and ends");
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut offered = Stream {
            size: Some(10),
            ..Stream::new(Some(1), 1, Owner { holder: None, epoch: 0 }, "a".into(), None, socket.into())
        };
        offered.waiting = Instant::now().checked_sub(NO_CREDIT_FOR);
        assert!(matches!(unread(&mut offered), Next::Unread), "a page's download waits for the person");
    }

    #[test]
    fn a_download_waits_on_its_receiver_only_so_long() {
        let (socket, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut stream = Stream {
            reader: Some((1, 1)),
            ..Stream::new(Some(1), 1, Owner { holder: None, epoch: 0 }, "a".into(), None, socket.into())
        };
        assert!(wait_on_receiver(&mut stream).is_some_and(|left| left <= NO_CREDIT_FOR));
        assert!(stream.waiting.is_some(), "the clock starts once it waits on the receiver");
        stream.waiting = Instant::now().checked_sub(NO_CREDIT_FOR);
        assert_eq!(wait_on_receiver(&mut stream), None);
    }

    /// Whoever lists a download, receiving it or only offered it, hears that it is gone however many notices fill its
    /// queue: nothing else would end it there.
    #[test]
    fn a_download_is_told_it_is_gone_past_the_notices() {
        let viewers = Viewers::default();
        let mut queued = viewers.never_reading(7);
        let offer = Message::FileOffer { lease_epoch: 1, file: 9, size: None, name: "a".into() };
        while viewers.send_notice_to(7, &offer) {}
        queued();
        tell_gone(&viewers, Some((7, 1)), 1);
        tell_gone(&viewers, Some((7, 1)), 2);
        assert_eq!(
            queued(),
            [Message::FileGone { lease_epoch: 1, file: 1 }, Message::FileGone { lease_epoch: 1, file: 2 }]
        );
    }

    /// A download belongs to the lease it began in, a person's only once they pressed something in it: the agent's,
    /// even announced late, never reaches a person who took control after it, nor the agent once control came back.
    #[test]
    fn a_download_is_the_lease_s_it_began_in_and_a_person_s_only_after_they_acted() {
        let at = Duration::from_millis;
        let mut files = Files::default();
        assert!(belongs(&files, at(5)), "the first lease is the agent's");
        files.lease = Owner { holder: Some(7), epoch: 1 };
        files.lease_since = Some(at(10));
        assert!(!belongs(&files, at(5)), "begun under the agent, announced after the takeover");
        assert!(!belongs(&files, at(20)), "begun before the person did anything");
        files.acted = Some(at(30));
        assert!(!belongs(&files, at(20)), "still begun before they acted");
        assert!(belongs(&files, at(40)), "begun after their click");
        files.lease = Owner::default();
        files.lease_since = Some(at(50));
        files.acted = None;
        assert!(!belongs(&files, at(40)), "begun in the person's lease, announced once the agent has control");
        assert!(belongs(&files, at(60)), "the agent's again");
    }

    #[test]
    fn names_lose_paths_and_control_characters_and_keep_their_bound() {
        assert_eq!(sanitized("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(sanitized("rel\u{0}at\nório.pdf"), "rel_at_ório.pdf");
        assert_eq!(sanitized(".hidden"), "hidden");
        assert_eq!(sanitized("  "), "download");
        let long = "é".repeat(300);
        let cut = sanitized(&long);
        assert!(cut.len() <= MAX_FILE_NAME && cut.chars().all(|c| c == 'é'));
    }
}
