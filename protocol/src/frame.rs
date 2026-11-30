//! Framing on the Unix socket between the admin application and the display server.
//!
//! A frame is a little-endian `u32` body length followed by the body. The body's first byte says
//! what it carries: a protocol [`Message`] relayed for one viewer, or a link-control record: the
//! admin application's, and the display's answer to opening a page. Each connection serves one viewer, but for one
//! that opens with an [`Link::Inject`] instead of an [`Link::Attach`]: it carries one injection line and its answer;
//! and one that opens with [`Link::AgentFiles`]: the automation agent's files.

use crate::{Direction, Error, Message, Reader, Writer, https_ascii_url};

const RELAY: u8 = 0;
const ATTACH: u8 = 1;
const GRANT: u8 = 2;
const SETTINGS: u8 = 3;
const OPEN_PAGE: u8 = 4;
const PAGE_OPENED: u8 = 5;
const MEDIA_DISCARDED: u8 = 6;
const PATH_CHANGED: u8 = 7;
const INJECT: u8 = 8;
const INJECTED: u8 = 9;
const AGENT_FILES: u8 = 10;
const PAGE_TITLE: u8 = 11;
const INSPECT: u8 = 12;
const INSPECTED: u8 = 13;
const ARCHIVE: u8 = 14;
const TAB_REFUSED: u8 = 15;
const TAB_CRASHED: u8 = 16;
const SCRIPT: u8 = 17;
const SCRIPTED: u8 = 18;
const SCRIPT_STOP: u8 = 19;
const NAVIGATE: u8 = 20;
const NAVIGATED: u8 = 21;
const NAVIGATE_STOP: u8 = 22;
const PASSKEY: u8 = 23;
const PASSKEY_ARMED: u8 = 24;
const PASSKEY_ENDED: u8 = 25;
const PASSKEY_STOP: u8 = 26;
/// The longest injection line, and answer, an `Inject` or `Injected` carries: the display's `u` line with the longest
/// text it types for the agent ([`crate::MAX_TEXT`] bytes, two hex digits each), with room for the command and its
/// target.
pub const MAX_INJECTION: usize = 2 * crate::MAX_TEXT + 64;
/// The longest address an `OpenPage` carries.
pub const MAX_PAGE_URL: usize = 2048;
/// The longest title [`Link::PageTitle`] carries, in bytes.
pub const MAX_PAGE_TITLE: usize = 512;
/// The longest question an `Inspect` carries, and answer an `Inspected` does.
pub const MAX_INSPECT_QUERY: usize = 8192;
pub const MAX_INSPECTION: usize = 256 * 1024;
/// The longest script a session with Developer tools runs on its page, the most of it one `Script` frame carries, and
/// the longest answer a `Scripted` does.
pub const MAX_SCRIPT: usize = 512 * 1024;
pub const MAX_SCRIPT_PART: usize = 48 * 1024;
pub const MAX_SCRIPTED: usize = 1024 * 1024;
/// How long a script may run on its page once the page that shows is found (within [`INSPECT_WAIT`]): the launcher
/// gives one up past it when the browser next says anything. The display waits for both and a little longer, and has
/// the launcher give one up then, whatever the browser says: one that waits for ever on a quiet page is given up
/// there. One that runs on without yielding is ended in its page by the browser itself when this time is over (the
/// evaluation's own `timeout`), given up before that or not. The admin waits a little longer than the display.
pub const SCRIPT_RUN: std::time::Duration = std::time::Duration::from_secs(30);
pub const SCRIPT_WAIT: std::time::Duration = std::time::Duration::from_secs(41);
/// How long the display waits for the launcher's answer to an `Inspect`: the admin waits a little longer.
pub const INSPECT_WAIT: std::time::Duration = std::time::Duration::from_secs(8);
/// The longest request a `Navigate` carries (an address and a question as an `Inspect`'s), and answer a `Navigated`
/// does (what became of the navigation, and a page's answer as an `Inspected`'s).
pub const MAX_NAVIGATE: usize = MAX_INSPECT_QUERY + MAX_PAGE_URL + 256;
pub const MAX_NAVIGATED: usize = MAX_INSPECTION + 8192;
/// How long the launcher waits for a page it navigated to load, once the browser began: past it, the navigation is
/// answered as not loaded yet, when the browser next says anything. The display waits for the finding of the page
/// that shows, this, and the reading, and a little longer, and has the launcher give the navigation up then,
/// whatever the browser says. The admin waits a little longer than the display.
pub const NAVIGATE_LOAD: std::time::Duration = std::time::Duration::from_secs(20);
pub const NAVIGATE_WAIT: std::time::Duration = std::time::Duration::from_secs(38);
/// The longest request a `Passkey` carries (the passkey, its key among it), and answer a `PasskeyArmed` or a
/// `PasskeyEnded` does (a passkey a site registered among it).
pub const MAX_PASSKEY: usize = 16 * 1024;
/// How long the launcher may take to find the page that shows and set its authenticator up: the display waits that
/// long for its first word, the admin a little longer. Then how long a passkey stays in the browser at most: the
/// display has the launcher take it out past it, and waits [`PASSKEY_CLEANUP`] more for its word that it is out.
pub const PASSKEY_ARM_WAIT: std::time::Duration = std::time::Duration::from_secs(15);
pub const PASSKEY_LIFE: std::time::Duration = std::time::Duration::from_secs(60);
pub const PASSKEY_CLEANUP: std::time::Duration = std::time::Duration::from_secs(10);

/// How long an `OpenPage` may wait for its answer before it is given up: by the admin for the display's
/// `PageOpened`, by the display for the launcher's, and by the launcher for Chromium's.
pub const PAGE_OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The ranges a viewer's [`Settings`] may take.
pub const BITRATE_KBPS: std::ops::RangeInclusive<u32> = 100..=50_000;
pub const MAX_FPS: std::ops::RangeInclusive<u8> = 1..=120;

/// The sizes an output may take, in pixels, both even: what the protocol's video carries. AV1 and H.264 are announced
/// at level 4.0 (see the crate's codecs), whose pictures hold at most 2,359,296 (AV1) and 2,097,152 (H.264) pixels, and
/// past that AV1 would still write level 4.0 while openh264 raises its level by itself. The display checks its output
/// by this rule ([`output_size_ok`]), the admin its `ADMIN_OUTPUT` and every size asked for, and the controller every
/// session's (`controller/src/request.rs`, `validate`).
pub const OUTPUT_WIDTH: std::ops::RangeInclusive<u32> = 320..=1920;
pub const OUTPUT_HEIGHT: std::ops::RangeInclusive<u32> = 240..=1080;

/// Whether an output of `width` x `height` follows [`OUTPUT_WIDTH`] and [`OUTPUT_HEIGHT`], both even, and is not one
/// SVT-AV1 crashes on (see [`svt_av1_crashes`]).
pub fn output_size_ok(width: u32, height: u32) -> bool {
    OUTPUT_WIDTH.contains(&width)
        && OUTPUT_HEIGHT.contains(&height)
        && width.is_multiple_of(2)
        && height.is_multiple_of(2)
        && !svt_av1_crashes(width, height)
}

/// A `WIDTHxHEIGHT` output size that follows [`output_size_ok`], as the admin, the display, and the browser's launcher
/// are configured with one.
pub fn parse_output_size(text: &str) -> Option<(u32, u32)> {
    let (width, height) = text.split_once('x')?;
    let (width, height) = (width.parse().ok()?, height.parse().ok()?);
    output_size_ok(width, height).then_some((width, height))
}

/// The size rule [`output_size_ok`] holds, in words, for the messages that refuse a size.
pub const OUTPUT_SIZE_RULE: &str = "even, within 320x240 and 1920x1080, and not one SVT-AV1 crashes on (one side 2 to 8 pixels past a multiple of 64, the other 10 to 16)";

/// A `#rrggbb` color as `0xRRGGBB`: the display's background, which the controller's `CONTROLLER_DISPLAY_BACKGROUND`
/// sets, is configured with one, and both refuse anything else.
pub fn parse_color(text: &str) -> Option<u32> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then(|| u32::from_str_radix(hex, 16).ok())?
}

/// Whether SVT-AV1 3.1.2 crashes encoding a `width` x `height` picture: when, past their last whole 64-pixel
/// superblock, one side has 2 to 8 pixels left and the other 10 to 16 (every even pair mapped, a page left unmapped
/// past each plane; 1488x962 is one). A video region is the output's size, or whole tiles of 64 clipped at its edges,
/// so its sides leave what the output's leave, or none: an output that passes keeps every region clear of it.
pub fn svt_av1_crashes(width: u32, height: u32) -> bool {
    let (small, large) = (2..=8, 10..=16);
    let (w, h) = (width % 64, height % 64);
    (small.contains(&w) && large.contains(&h)) || (large.contains(&w) && small.contains(&h))
}

wire_enum! {
    /// The codec a viewer's stream should use when its client can decode it.
    #[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize), serde(rename_all = "snake_case"))]
    pub enum CodecChoice ("codec choice") {
        /// The best codec the client can decode: AV1, then H.264.
        Auto = 0,
        Av1 = 1,
        H264 = 2,
        /// Lossless tiles only.
        TilesOnly = 3,
    }
}

/// A viewer's encoding settings, as the admin sets them and a `Settings` link frame carries them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Settings {
    pub codec: CodecChoice,
    pub bitrate_kbps: u32,
    pub max_fps: u8,
}

impl Settings {
    /// Whether the bitrate and the frame-rate cap are within [`BITRATE_KBPS`] and [`MAX_FPS`].
    pub fn valid(&self) -> bool {
        BITRATE_KBPS.contains(&self.bitrate_kbps) && MAX_FPS.contains(&self.max_fps)
    }
}

/// What a viewer starts with.
impl Default for Settings {
    fn default() -> Settings {
        Settings { codec: CodecChoice::Auto, bitrate_kbps: 2500, max_fps: 60 }
    }
}

/// A recorder's stream: its picture's size against the screen's, in percent, and the encoder's constant quality (the
/// higher, the smaller and the less sharp).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Archive {
    pub scale: u8,
    pub crf: u8,
}

impl Archive {
    /// Whether the encoder takes these: a picture no larger than the screen, and a quality within AV1's range.
    pub fn valid(&self) -> bool {
        (25..=100).contains(&self.scale) && (1..=63).contains(&self.crf)
    }
}

/// Text that may hold a passkey's private key: carried as it is, never shown by `Debug`, so no log line that prints a
/// [`Link`] prints it.
#[derive(Clone, PartialEq, Eq)]
pub struct Sealed(pub String);

impl std::fmt::Debug for Sealed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Sealed({} bytes)", self.0.len())
    }
}

/// What travels on the admin <-> display link.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// A protocol message for (or from) this connection's viewer.
    Relay(Message),
    /// Admin -> display, first frame: who this viewer is.
    Attach { viewer: u64 },
    /// Admin -> display: the control lease. `holder` is true only on the holder's connection; every
    /// grant carries a new `lease_epoch`, and input fenced by any other epoch is refused.
    Grant { lease_epoch: u32, holder: bool },
    /// Admin -> display: this viewer's encoding settings. A codec change starts a new configuration epoch.
    Settings(Settings),
    /// Admin -> display, before the hello: this connection is a recorder's, for the replay. It gets the whole screen as
    /// one AV1 video (see [`Archive`]) and no tiles, a frame only when the screen changed.
    Archive(Archive),
    /// Admin -> display, on the lease holder's connection at `lease_epoch` only: open `url` (https) in the browser,
    /// in place of every page it shows. The admin chooses the address (a public demo's page); no viewer can.
    OpenPage { request: u32, lease_epoch: u32, url: String },
    /// Display -> admin: whether the browser opened request `request`'s page.
    PageOpened { request: u32, opened: bool },
    /// Admin -> display: the network simulator lost the `Video` or `Tiles` message of `revision`, so no acknowledgement
    /// will come for it.
    MediaDiscarded { revision: u64 },
    /// Admin -> display: this viewer's media changed paths (its direct path failed, see the crate's docs): whatever
    /// was in flight will not be acknowledged, the measurements of the old path no longer hold, and the client needs a
    /// new epoch.
    PathChanged,
    /// Admin -> display, the only frame of its connection: one `cua-inject v1` line for the automation agent, served
    /// as the agent's own injection socket serves it (refused while a person holds control).
    Inject { line: String },
    /// Display -> admin: that line's answer, sent once its effect is in.
    Injected { answer: String },
    /// Admin -> display, the only frame of its connection: what the agent asks of the page's structure, as JSON
    /// (see the launcher's `inspect.js`).
    Inspect { query: String },
    /// Display -> admin: the page's answer as JSON, empty for none.
    Inspected { answer: String },
    /// Admin -> display, the only frames of its connection: a script for the page shown, in a session whose person
    /// chose Developer tools (the launcher runs it there alone), in parts of at most [`MAX_SCRIPT_PART`] bytes, the
    /// last one marked: at most [`MAX_SCRIPT`] bytes in all.
    Script { last: bool, part: String },
    /// Display -> admin: what the browser answered the script's evaluation, as JSON, empty for none.
    Scripted { answer: String },
    /// Admin -> display, on a script's connection, after its last part: a person is taking control, so the script
    /// must not be written to the browser if it has not been, and what it answers is no longer waited for. The
    /// display's `Scripted` that follows says the launcher holds it no more: it is not written after that (one
    /// written before may still run in the browser).
    ScriptStop,
    /// Admin -> display, the first frame of its connection: the agent takes the page shown to an address and reads
    /// it there, as JSON (`url`, and `read`: a question as an `Inspect`'s, or null).
    Navigate { request: String },
    /// Display -> admin: what became of the navigation and what the page answered, as JSON, empty for none.
    Navigated { answer: String },
    /// Admin -> display, on a navigation's connection: a person is taking control, so the navigation must not begin
    /// if it has not, and is waited for no longer. The display's `Navigated` that follows says the launcher holds
    /// it no more: nothing of it begins after that.
    NavigateStop,
    /// Admin -> display, the first frame of its connection: a passkey for the page that shows, as JSON (see the
    /// launcher's `Pages::passkey`): put in a virtual authenticator of that page's for one sign-in or one
    /// registration, and taken out again. The connection stays open while it is in: closing it takes it out.
    Passkey { request: Sealed },
    /// Display -> admin, on a passkey's connection: the launcher's first word, as JSON: the passkey is in (`armed`),
    /// or why it is not; empty for none.
    PasskeyArmed { answer: String },
    /// Display -> admin, on a passkey's connection: the launcher's last word, as JSON: how it ended, whether it is
    /// out of the browser, and a passkey the site registered; empty for none.
    PasskeyEnded { answer: Sealed },
    /// Admin -> display, on a passkey's connection: take it out now (the agent is done, a person is taking control,
    /// or its time is over). The display's `PasskeyEnded` that follows says whether it is out.
    PasskeyStop,
    /// Admin -> display, first frame: this connection carries the automation agent's files, as the holder's would,
    /// while no person holds control: downloads, the page's file chooser and uploads. It gets no media and no sound,
    /// and none of its other input is applied.
    AgentFiles,
    /// Display -> admin, on the agent's files link: the title of the browser window on screen, when it changes (and as
    /// the link opens), at most [`MAX_PAGE_TITLE`] bytes. The admin's timeline says what page the session was on.
    PageTitle { title: String },
    /// Display -> admin, on the agent's files link: the browser closed a new tab as it opened, for it already kept the
    /// `limit` tabs a session may keep (`BROWSER_MAX_TABS`). The admin tells the agent at its next tool result.
    TabRefused { limit: u16 },
    /// Display -> admin, on the agent's files link: a tab's page crashed, and whether the kernel ended its process as
    /// the browser reached its memory limit (`memory`) or it crashed some other way. The admin tells the agent at its
    /// next tool result.
    TabCrashed { memory: bool },
}

/// Fills in the length in front of a frame body written after four placeholder bytes.
fn framed(mut frame: Vec<u8>) -> Vec<u8> {
    let len = (frame.len() - 4) as u32;
    frame[..4].copy_from_slice(&len.to_le_bytes());
    frame
}

impl Link {
    pub fn encode(&self) -> Vec<u8> {
        // The length goes in front once the body is written.
        let mut body = vec![0; 4];
        let mut w = Writer(&mut body);
        match self {
            Link::Relay(message) => return Link::relay(message),
            Link::Attach { viewer } => {
                w.u8(ATTACH);
                w.u64(*viewer);
            }
            Link::Grant { lease_epoch, holder } => {
                w.u8(GRANT);
                w.u32(*lease_epoch);
                w.u8(u8::from(*holder));
            }
            Link::Settings(settings) => {
                w.u8(SETTINGS);
                w.u8(settings.codec as u8);
                w.u32(settings.bitrate_kbps);
                w.u8(settings.max_fps);
            }
            Link::OpenPage { request, lease_epoch, url } => {
                assert!(page_url(url), "an https address of at most MAX_PAGE_URL bytes");
                w.u8(OPEN_PAGE);
                w.u32(*request);
                w.u32(*lease_epoch);
                w.bytes(url.as_bytes());
            }
            Link::Inspect { query } => {
                assert!(query.len() <= MAX_INSPECT_QUERY, "a question of at most MAX_INSPECT_QUERY bytes");
                w.u8(INSPECT);
                w.bytes(query.as_bytes());
            }
            Link::Inspected { answer } => {
                assert!(answer.len() <= MAX_INSPECTION, "an answer of at most MAX_INSPECTION bytes");
                w.u8(INSPECTED);
                w.bytes(answer.as_bytes());
            }
            Link::Script { last, part } => {
                assert!(part.len() <= MAX_SCRIPT_PART, "a part of at most MAX_SCRIPT_PART bytes");
                w.u8(SCRIPT);
                w.u8(u8::from(*last));
                w.bytes(part.as_bytes());
            }
            Link::Scripted { answer } => {
                assert!(answer.len() <= MAX_SCRIPTED, "an answer of at most MAX_SCRIPTED bytes");
                w.u8(SCRIPTED);
                w.bytes(answer.as_bytes());
            }
            Link::ScriptStop => w.u8(SCRIPT_STOP),
            Link::Navigate { request } => {
                assert!(request.len() <= MAX_NAVIGATE, "a request of at most MAX_NAVIGATE bytes");
                w.u8(NAVIGATE);
                w.bytes(request.as_bytes());
            }
            Link::Navigated { answer } => {
                assert!(answer.len() <= MAX_NAVIGATED, "an answer of at most MAX_NAVIGATED bytes");
                w.u8(NAVIGATED);
                w.bytes(answer.as_bytes());
            }
            Link::NavigateStop => w.u8(NAVIGATE_STOP),
            Link::Passkey { request } => {
                assert!(request.0.len() <= MAX_PASSKEY, "a request of at most MAX_PASSKEY bytes");
                w.u8(PASSKEY);
                w.bytes(request.0.as_bytes());
            }
            Link::PasskeyArmed { answer } => {
                assert!(answer.len() <= MAX_PASSKEY, "an answer of at most MAX_PASSKEY bytes");
                w.u8(PASSKEY_ARMED);
                w.bytes(answer.as_bytes());
            }
            Link::PasskeyEnded { answer } => {
                assert!(answer.0.len() <= MAX_PASSKEY, "an answer of at most MAX_PASSKEY bytes");
                w.u8(PASSKEY_ENDED);
                w.bytes(answer.0.as_bytes());
            }
            Link::PasskeyStop => w.u8(PASSKEY_STOP),
            Link::PageOpened { request, opened } => {
                w.u8(PAGE_OPENED);
                w.u32(*request);
                w.u8(u8::from(*opened));
            }
            Link::MediaDiscarded { revision } => {
                w.u8(MEDIA_DISCARDED);
                w.u64(*revision);
            }
            Link::PathChanged => w.u8(PATH_CHANGED),
            Link::AgentFiles => w.u8(AGENT_FILES),
            Link::Archive(archive) => {
                w.u8(ARCHIVE);
                w.u8(archive.scale);
                w.u8(archive.crf);
            }
            Link::PageTitle { title } => {
                assert!(title.len() <= MAX_PAGE_TITLE, "a title of at most MAX_PAGE_TITLE bytes");
                w.u8(PAGE_TITLE);
                w.bytes(title.as_bytes());
            }
            Link::TabRefused { limit } => {
                w.u8(TAB_REFUSED);
                w.u16(*limit);
            }
            Link::TabCrashed { memory } => {
                w.u8(TAB_CRASHED);
                w.u8(u8::from(*memory));
            }
            Link::Inject { line } => {
                assert!(injection(line), "a printable ASCII line of at most MAX_INJECTION bytes");
                w.u8(INJECT);
                w.bytes(line.as_bytes());
            }
            Link::Injected { answer } => {
                assert!(injection(answer), "a printable ASCII answer of at most MAX_INJECTION bytes");
                w.u8(INJECTED);
                w.bytes(answer.as_bytes());
            }
        }
        framed(body)
    }

    /// One relayed message's frame, written straight from the message (no copy of it, and one buffer sized up
    /// front): what the display sends each viewer for every frame.
    pub fn relay(message: &Message) -> Vec<u8> {
        let mut body = Vec::with_capacity(5 + message.size_hint());
        body.extend_from_slice(&[0; 4]);
        body.push(RELAY);
        message.encode_into(&mut body);
        framed(body)
    }

    /// Decodes one frame body that travelled in `direction`. Each link-control record travels one way: from the admin
    /// application to the display (`ClientToServer`), but `PageOpened`, `Injected`, `PageTitle`, `TabRefused` and `TabCrashed` back
    /// (`ServerToClient`).
    pub fn decode(body: &[u8], direction: Direction) -> Result<Link, Error> {
        let mut r = Reader(body);
        let tag = r.u8().map_err(|_| Error::Empty)?;
        let link = match (tag, direction) {
            (RELAY, _) => return Ok(Link::Relay(Message::decode(r.rest(), direction)?)),
            (ATTACH, Direction::ClientToServer) => Link::Attach { viewer: r.u64()? },
            (GRANT, Direction::ClientToServer) => Link::Grant { lease_epoch: r.u32()?, holder: r.bool()? },
            (SETTINGS, Direction::ClientToServer) => {
                let settings =
                    Settings { codec: CodecChoice::from_wire(r.u8()?)?, bitrate_kbps: r.u32()?, max_fps: r.u8()? };
                if !settings.valid() {
                    return Err(Error::InvalidValue("settings"));
                }
                Link::Settings(settings)
            }
            (OPEN_PAGE, Direction::ClientToServer) => {
                let (request, lease_epoch) = (r.u32()?, r.u32()?);
                let url = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if !page_url(url) {
                    return Err(Error::InvalidValue("page address"));
                }
                Link::OpenPage { request, lease_epoch, url: url.to_owned() }
            }
            (INSPECT, Direction::ClientToServer) => {
                let query = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if query.len() > MAX_INSPECT_QUERY {
                    return Err(Error::InvalidValue("inspect question"));
                }
                Link::Inspect { query: query.to_owned() }
            }
            (INSPECTED, Direction::ServerToClient) => {
                let answer = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if answer.len() > MAX_INSPECTION {
                    return Err(Error::InvalidValue("inspect answer"));
                }
                Link::Inspected { answer: answer.to_owned() }
            }
            (SCRIPT, Direction::ClientToServer) => {
                let last = r.bool()?;
                let part = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if part.len() > MAX_SCRIPT_PART {
                    return Err(Error::InvalidValue("script part"));
                }
                Link::Script { last, part: part.to_owned() }
            }
            (SCRIPT_STOP, Direction::ClientToServer) => Link::ScriptStop,
            (NAVIGATE, Direction::ClientToServer) => {
                let request = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if request.len() > MAX_NAVIGATE {
                    return Err(Error::InvalidValue("navigation request"));
                }
                Link::Navigate { request: request.to_owned() }
            }
            (NAVIGATE_STOP, Direction::ClientToServer) => Link::NavigateStop,
            (NAVIGATED, Direction::ServerToClient) => {
                let answer = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if answer.len() > MAX_NAVIGATED {
                    return Err(Error::InvalidValue("navigation answer"));
                }
                Link::Navigated { answer: answer.to_owned() }
            }
            (PASSKEY, Direction::ClientToServer) => Link::Passkey { request: Sealed(passkey_text(r.rest())?) },
            (PASSKEY_ARMED, Direction::ServerToClient) => Link::PasskeyArmed { answer: passkey_text(r.rest())? },
            (PASSKEY_ENDED, Direction::ServerToClient) => {
                Link::PasskeyEnded { answer: Sealed(passkey_text(r.rest())?) }
            }
            (PASSKEY_STOP, Direction::ClientToServer) => Link::PasskeyStop,
            (SCRIPTED, Direction::ServerToClient) => {
                let answer = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if answer.len() > MAX_SCRIPTED {
                    return Err(Error::InvalidValue("script answer"));
                }
                Link::Scripted { answer: answer.to_owned() }
            }
            (PAGE_OPENED, Direction::ServerToClient) => Link::PageOpened { request: r.u32()?, opened: r.bool()? },
            (MEDIA_DISCARDED, Direction::ClientToServer) => Link::MediaDiscarded { revision: r.u64()? },
            (PATH_CHANGED, Direction::ClientToServer) => Link::PathChanged,
            (AGENT_FILES, Direction::ClientToServer) => Link::AgentFiles,
            (ARCHIVE, Direction::ClientToServer) => {
                let archive = Archive { scale: r.u8()?, crf: r.u8()? };
                if !archive.valid() {
                    return Err(Error::InvalidValue("archive settings"));
                }
                Link::Archive(archive)
            }
            (INJECT, Direction::ClientToServer) => Link::Inject { line: injection_text(r.rest())? },
            (INJECTED, Direction::ServerToClient) => Link::Injected { answer: injection_text(r.rest())? },
            (PAGE_TITLE, Direction::ServerToClient) => {
                let title = std::str::from_utf8(r.rest()).map_err(|_| Error::InvalidValue("utf-8"))?;
                if title.len() > MAX_PAGE_TITLE {
                    return Err(Error::InvalidValue("page title"));
                }
                Link::PageTitle { title: title.to_owned() }
            }
            (TAB_REFUSED, Direction::ServerToClient) => Link::TabRefused { limit: r.u16()? },
            (TAB_CRASHED, Direction::ServerToClient) => Link::TabCrashed { memory: r.bool()? },
            _ => return Err(Error::UnknownKind(tag)),
        };
        r.finish()?;
        Ok(link)
    }
}

/// A passkey frame's text: UTF-8 of at most [`MAX_PASSKEY`] bytes.
fn passkey_text(bytes: &[u8]) -> Result<String, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidValue("utf-8"))?;
    if text.len() > MAX_PASSKEY {
        return Err(Error::InvalidValue("passkey"));
    }
    Ok(text.to_owned())
}

/// An address the browser may be told to open: https, printable ASCII, at most [`MAX_PAGE_URL`] bytes.
pub fn page_url(url: &str) -> bool {
    https_ascii_url(url, MAX_PAGE_URL)
}

/// An injection line or answer a link may carry: printable ASCII, not empty, at most [`MAX_INJECTION`] bytes.
pub fn injection(text: &str) -> bool {
    !text.is_empty() && text.len() <= MAX_INJECTION && text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

fn injection_text(bytes: &[u8]) -> Result<String, Error> {
    let text = std::str::from_utf8(bytes).map_err(|_| Error::InvalidValue("injection"))?;
    if !injection(text) {
        return Err(Error::InvalidValue("injection"));
    }
    Ok(text.to_owned())
}

/// Largest frame body accepted in `direction`.
pub fn max_body(direction: Direction) -> usize {
    1 + direction.max_message_size()
}

/// Largest number of bytes a caller may push at once; read from the socket in chunks of at most this size.
pub const MAX_CHUNK: usize = 64 * 1024;

/// Incremental frame splitter. It never holds more than one partial frame plus one chunk: the caller pushes a chunk
/// of at most [`MAX_CHUNK`] bytes and then takes every complete frame before pushing again.
#[derive(Debug)]
pub struct FrameReader {
    buf: Vec<u8>,
    start: usize,
    max: usize,
}

impl FrameReader {
    pub fn new(direction: Direction) -> FrameReader {
        FrameReader { buf: Vec::new(), start: 0, max: max_body(direction) }
    }

    /// Appends one received chunk. Fails on an oversized chunk, on more retained bytes than one frame and one chunk,
    /// and as soon as the buffered frame header declares a body over the bound.
    pub fn push(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > MAX_CHUNK || self.retained() + bytes.len() > 4 + self.max + MAX_CHUNK {
            return Err(Error::TooLarge);
        }
        if self.start > 0 {
            self.buf.drain(..self.start);
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
        self.check_head()
    }

    /// Returns the next complete frame body, if one is buffered.
    pub fn next_body(&mut self) -> Result<Option<Vec<u8>>, Error> {
        self.check_head()?;
        let Some(len) = self.declared() else { return Ok(None) };
        if self.retained() < 4 + len {
            return Ok(None);
        }
        let body = self.buf[self.start + 4..self.start + 4 + len].to_vec();
        self.start += 4 + len;
        self.check_head()?;
        Ok(Some(body))
    }

    fn retained(&self) -> usize {
        self.buf.len() - self.start
    }

    fn declared(&self) -> Option<usize> {
        let head = self.buf.get(self.start..self.start + 4)?;
        Some(u32::from_le_bytes(head.try_into().expect("four bytes")) as usize)
    }

    fn check_head(&self) -> Result<(), Error> {
        match self.declared() {
            Some(len) if len > self.max => Err(Error::TooLarge),
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Link, MAX_NAVIGATE, MAX_PASSKEY, NAVIGATE, PASSKEY, Sealed, output_size_ok, parse_color, parse_output_size,
    };
    use crate::Direction;

    #[test]
    fn a_navigation_goes_one_way_and_its_answer_the_other_within_their_bounds() {
        let asked = Link::Navigate { request: r#"{"url":"https://e.test/","read":null}"#.into() };
        let body = &asked.encode()[4..];
        assert_eq!(Link::decode(body, Direction::ClientToServer).unwrap(), asked);
        assert!(Link::decode(body, Direction::ServerToClient).is_err(), "a display asks no navigation");
        let answer = Link::Navigated { answer: r#"{"navigation":{"outcome":"loaded"},"read":null}"#.into() };
        let body = &answer.encode()[4..];
        assert_eq!(Link::decode(body, Direction::ServerToClient).unwrap(), answer);
        assert!(Link::decode(body, Direction::ClientToServer).is_err());
        let stop = &Link::NavigateStop.encode()[4..];
        assert_eq!(Link::decode(stop, Direction::ClientToServer).unwrap(), Link::NavigateStop);
        // Past its bound, a request is refused as it is read.
        let mut long = vec![NAVIGATE];
        long.extend(std::iter::repeat_n(b'a', MAX_NAVIGATE + 1));
        assert!(Link::decode(&long, Direction::ClientToServer).is_err());
    }

    #[test]
    fn a_passkey_goes_one_way_and_its_words_the_other_and_its_key_is_never_shown() {
        let asked = Link::Passkey { request: Sealed(r#"{"private_key":"c2VjcmV0"}"#.into()) };
        let body = &asked.encode()[4..];
        assert_eq!(Link::decode(body, Direction::ClientToServer).unwrap(), asked);
        assert!(Link::decode(body, Direction::ServerToClient).is_err(), "a display asks no passkey");
        assert!(!format!("{asked:?}").contains("c2VjcmV0"), "{asked:?}");
        let armed = Link::PasskeyArmed { answer: r#"{"armed":true}"#.into() };
        assert_eq!(Link::decode(&armed.encode()[4..], Direction::ServerToClient).unwrap(), armed);
        assert!(Link::decode(&armed.encode()[4..], Direction::ClientToServer).is_err());
        let ended = Link::PasskeyEnded { answer: Sealed(r#"{"credential":{"private_key":"a2V5"}}"#.into()) };
        assert_eq!(Link::decode(&ended.encode()[4..], Direction::ServerToClient).unwrap(), ended);
        assert!(!format!("{ended:?}").contains("a2V5"));
        let stop = &Link::PasskeyStop.encode()[4..];
        assert_eq!(Link::decode(stop, Direction::ClientToServer).unwrap(), Link::PasskeyStop);
        let mut long = vec![PASSKEY];
        long.extend(std::iter::repeat_n(b'a', MAX_PASSKEY + 1));
        assert!(Link::decode(&long, Direction::ClientToServer).is_err());
    }

    #[test]
    fn output_sizes_stay_within_what_the_announced_video_level_carries() {
        for (w, h) in [(1280, 800), (320, 240), (1920, 1080), (1440, 900), (1366, 768), (1680, 1050), (1488, 970)] {
            assert!(output_size_ok(w, h), "{w}x{h}");
        }
        for (w, h) in [
            (1281, 800),
            (1280, 801),
            (318, 240),
            (320, 238),
            (1922, 1080),
            (1920, 1082),
            (2560, 1440),
            (1488, 962),
            (1104, 900),
        ] {
            assert!(!output_size_ok(w, h), "{w}x{h}");
        }
    }

    #[test]
    fn an_output_size_is_read_as_width_x_height_and_follows_the_rule() {
        assert_eq!(parse_output_size("1280x800"), Some((1280, 800)));
        for bad in ["1281x800", "1922x1080", "1488x962", "1280", "x800", "-2x4", "1280x800x2", ""] {
            assert_eq!(parse_output_size(bad), None, "{bad}");
        }
    }

    #[test]
    fn a_color_is_read_as_six_hex_digits_after_a_hash() {
        assert_eq!(parse_color("#f3f6fb"), Some(0xf3f6fb));
        assert_eq!(parse_color("#00FF7a"), Some(0x00ff7a));
        for bad in ["f3f6fb", "#f3f6f", "#f3f6fb0", "#+3f6fb", "#f3f6fg", "# f3f6f", "#fff", ""] {
            assert_eq!(parse_color(bad), None, "{bad}");
        }
    }
}
