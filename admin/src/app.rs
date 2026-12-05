//! Browser sessions, their viewers, and the control lease.
//!
//! The admin application is the lease's authority. A grant gives one viewer connection control at a new epoch and is
//! sent to the display on that connection alone: on a takeover, or as the viewer opens a session nobody holds and no agent is
//! using (see [`Session::admit`]); every revocation (give back, a disconnect, a ping timeout, a logout, or an
//! expired login) moves to a newer epoch with no holder. Input is forwarded only from the holder at the current
//! epoch, and the display enforces the same rule independently.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use display_protocol::frame::Settings;
use display_protocol::{FILE_TICKET, LeaseHolder};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Mutex, Notify, mpsc, oneshot, watch};

use crate::agent::Agent;
use crate::auth::{Auth, LoginKey};
use crate::controller::Controller;
use crate::redact::Redactions;

pub struct Config {
    pub origin: String,
    pub state_dir: PathBuf,
    pub static_dir: PathBuf,
    /// Where the web client is served: `/`, or a path such as `/demo` (the page then lives under `/demo/`).
    pub static_path: String,
    /// The viewer SDK (`/sdk/`), served whatever page `static_dir` holds, so a custom client can build on it.
    pub sdk_dir: PathBuf,
    pub streams_dir: PathBuf,
    pub width: u32,
    pub height: u32,
    /// Where every browser says it is: its time zone and languages (the controller checks both).
    pub locale: Locale,
    /// Browser sessions at once, starting ones included.
    pub max_sessions: usize,
    /// The most frames a second any session's screen refreshes at or a viewer is sent (`ADMIN_MAX_FPS`, within
    /// [`FPS_LIMITS`]): no session asks for more.
    pub max_fps: u8,
    /// The most frames a second a session's screen refreshes at while nobody watches (`ADMIN_MAX_IDLE_FPS`): no more
    /// than `max_fps`, which it is unless set, so no session's start, an agent's among them, asks for more.
    pub max_idle_fps: u8,
    /// The public demo, when this installation is one (see `demo`).
    pub demo: Option<crate::demo::Demo>,
    /// The pages that may show the demo in a frame (`https://` origins), none for any other installation.
    pub frame_ancestors: Vec<String>,
    /// Whether the local MCP socket is served (see `local`): never in the demo.
    pub local_mcp: bool,
    /// Where viewers reach the direct path, `https://host:port`, when it is on (see `udp`).
    pub udp: Option<String>,
    /// The release this installation runs, the commit its installer names (`ADMIN_RELEASE`): the administrator's page
    /// compares it with the latest one, which https://easi.run/release.json names. None outside an installation.
    pub release: Option<String>,
    /// The passkey vault agents' passkeys come from (`ADMIN_PASSKEY_VAULT`, see `passkeys`), if any.
    pub passkey_vault: Option<crate::passkeys::Vault>,
}

/// What `ADMIN_MAX_FPS` takes, and with it every rate a session is started with: the range measured. Below 5 frames a
/// second an agent's calls that wait for a frame slow down further for little more saved; above 60 nothing was tried.
pub const FPS_LIMITS: std::ops::RangeInclusive<u8> = 5..=60;
/// What a session's screen refreshes at while nobody watches, unless its start says: the least, which costs its
/// browser the least.
pub const IDLE_FPS: u8 = 5;
/// The most a session's viewers are sent, unless its start says (or the installation's maximum is lower).
pub const WATCH_FPS: u8 = 30;

/// Where the administrator's page reads the latest release: the only address it reaches besides the admin's own.
pub const RELEASES: &str = "https://easi.run";

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Locale {
    pub timezone: String,
    pub languages: Vec<String>,
}

/// Lock order, outermost first: `sessions`, a session's `state`, `auth`, `tokens`, `profiles`, `egresses`; a session's
/// agent's activity (see `Agent::claim_if_idle`) is taken last. Two async locks are only tried under them, never waited
/// for: a session's `control` under its `state` (see [`Session::admit`]) and the agent's link under its activity. The demo's visits lock
/// stands alone: it is never held with any of them, either way. Taking one out of this order (even through a guard an `if let` condition
/// keeps alive into its body) can deadlock.
pub struct App {
    pub config: Config,
    pub auth: std::sync::Mutex<Auth>,
    pub controller: Controller,
    pub sessions: std::sync::Mutex<HashMap<String, Arc<Session>>>,
    /// Sessions being created, which count toward `max_sessions` until they are listed or undone.
    pub starting: std::sync::atomic::AtomicUsize,
    /// Set once the admin was told to stop (see `service::save_before_exit`): no session starts after it.
    pub stopping: std::sync::atomic::AtomicBool,
    pub next_viewer: AtomicU64,
    /// Download responses being served, across every session: each holds up to `FILE_WINDOW` bytes.
    pub downloads: Arc<std::sync::atomic::AtomicUsize>,
    /// The demo's visits and places (unused outside the demo).
    pub demo_visits: crate::demo::Visits,
    /// The agent tokens.
    pub tokens: std::sync::Mutex<crate::tokens::Tokens>,
    /// The accounts chats run with (see `chat`).
    pub chat_accounts: std::sync::Mutex<crate::chat::Accounts>,
    /// The account of each chat running, by its session: what its calls say they came through, and whether they still
    /// may act. A lock of its own, taken last: it holds no other.
    pub chats_running: std::sync::Mutex<HashMap<[u8; 12], (u64, String)>>,
    /// One start or account removal at a time, for as long as its containers and volumes take: an account's home has one
    /// writer, and is not removed while a chat is being given it.
    pub chat_changes: Mutex<()>,
    /// The saved profiles (see `profiles`).
    pub profiles: std::sync::Mutex<crate::profiles::Profiles>,
    /// The egresses (see `egresses`).
    pub egresses: std::sync::Mutex<crate::egresses::Egresses>,
    /// What agents may do with files (see `agent_files`).
    pub agent_files: std::sync::Mutex<crate::agent_files::Policies>,
    /// How sharp the replays recorded from now on are (see `replay`).
    pub replay_quality: std::sync::Mutex<crate::replay::ReplayQualities>,
    /// The direct path, when it is on (see `udp`). Its tickets' lock stands alone, as the demo's visits' does.
    pub udp: Option<crate::udp::Udp>,
    /// Stopped sessions' timelines (see `timeline`).
    pub runs: crate::timeline::Runs,
    /// Every session's replay recording (see `replay`).
    pub replays: Arc<crate::replay::Store>,
    /// The administrator's webhook, told when a person is needed (see `notify`).
    pub notify: crate::notify::Notifier,
    /// The passkey vault, and the counters easi.run gave its counted passkeys (see `passkeys`).
    pub passkeys: Arc<crate::passkeys::Passkeys>,
    /// What was kept of the sessions that ran as the admin last stopped (see `resume`).
    pub resumes: crate::resume::Resumes,
}

/// What a session's viewers may do, beyond watching, fixed when the session starts. The relay enforces it: what a
/// feature that is off would carry is dropped in both directions, whatever the client sends. It governs viewers only;
/// the agent's own calls do not pass through here.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Features {
    /// Pointer, wheel and keys from the control holder.
    pub keyboard_pointer: bool,
    /// Text copied on the page to the holder, and pasted from the holder.
    pub clipboard: bool,
    /// Files from the holder: drops and the page's file chooser.
    pub uploads: bool,
    /// Files the page downloads, to the holder.
    pub downloads: bool,
    /// The page's sound, live to viewers and in recordings.
    pub sound: bool,
    /// Recordings by the holder; a recording is a download, so it needs `downloads` too.
    pub recording: bool,
    /// What the agent does on screen, kept for the administrator's replay (see `replay`).
    pub replay: bool,
}

impl Default for Features {
    fn default() -> Features {
        Features {
            keyboard_pointer: true,
            clipboard: true,
            uploads: true,
            downloads: true,
            sound: true,
            recording: true,
            replay: true,
        }
    }
}

impl Features {
    /// The features as they take effect: recording only with downloads.
    pub fn effective(self) -> Features {
        Features { recording: self.recording && self.downloads, ..self }
    }
}

/// The network conditions simulated on this session's viewer streams.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Network {
    pub latency_ms: u32,
    pub loss_percent: f32,
    pub bandwidth_kbps: u32,
}

/// What a viewer connection receives from outside its relay, but for the lease and the stream settings: those are the
/// latest state, never queued behind it (see [`Viewer::lease`], [`Session::settings`]).
pub enum ToViewer {
    Close(&'static str),
    /// What the page shows of the session beyond its screen, as JSON (see `service::session_state`).
    State(String),
    /// What its containers use, as JSON, while this viewer watches that.
    Usage(String),
    /// Open `url` in place of the browser's pages, for this viewer while it holds the lease at `lease_epoch` (a demo
    /// switch); `opened` hears whether the browser did.
    Open {
        lease_epoch: u32,
        url: String,
        opened: oneshot::Sender<bool>,
    },
    /// The person's browser fetches a download: its relay sends the bytes here instead of to the WebSocket, and
    /// answers whether it took it.
    Download(Diversion, oneshot::Sender<bool>),
    /// The direct path's session this viewer opened with the ticket of offer `generation` (see `udp`).
    Udp {
        generation: u32,
        connection: wtransport::Connection,
    },
}

/// What the relay hands the download response: the pieces in order, then the end, or a failure.
pub enum Piece {
    Data(Bytes),
    End,
    Fail,
}

/// One download taken by the download endpoint.
pub struct Diversion {
    pub file: u32,
    pub lease_epoch: u32,
    /// The size it was offered with, which it must have.
    pub size: Option<u64>,
    pub pieces: mpsc::Sender<Piece>,
    pub progress: Arc<DownloadProgress>,
}

/// How far a download's response got, shared by the response and the relay; the relay is woken on every change.
#[derive(Default)]
pub struct DownloadProgress {
    /// Bytes the response took so far, and whether it was dropped.
    pub consumed: AtomicU64,
    pub dropped: AtomicBool,
    /// The response took the confirmed end: every byte went to the person's browser.
    pub delivered: AtomicBool,
}

/// A single-use ticket for one download, given to the holder that was offered it.
pub struct Ticket {
    pub viewer: u64,
    pub login: LoginKey,
    pub lease_epoch: u32,
    pub file: u32,
    pub size: Option<u64>,
    pub name: String,
}

pub struct Viewer {
    pub login: LoginKey,
    /// The client's own name for this connection, used by its control requests.
    pub token: String,
    pub tx: mpsc::Sender<ToViewer>,
    /// Whether it wants the session's usage now (see `relay::keep_told`).
    pub usage: watch::Sender<bool>,
    /// The lease as this viewer is told it, its epoch and who holds control: its relay passes it on to the client and,
    /// as a grant, to the display (see [`Session::announce`]).
    pub lease: watch::Sender<(u32, LeaseHolder)>,
    /// Wakes the relay when one of its downloads' responses moved on or went away.
    pub wake: Arc<Notify>,
    pub stats: ViewerStats,
}

#[derive(Default, Clone, Debug, Serialize)]
pub struct ViewerStats {
    pub frames_per_s: u32,
    pub kbit_per_s: u32,
    pub encode_us_p50: u32,
    pub encode_us_p95: u32,
    pub presented_per_s: u32,
    pub decode_us_p50: u32,
    pub hardware: bool,
    pub codec: String,
}

pub struct State {
    pub viewers: HashMap<u64, Viewer>,
    pub lease_epoch: u32,
    pub holder: Option<u64>,
    /// The agent was killed by the last takeover and must be restarted on give back.
    pub agent_terminated: bool,
    /// Control was last the agent's by choice: the person gave it back, or the agent started the session. A viewer
    /// opening then watches however long the agent has been quiet; the person takes control with a takeover.
    pub agent_last: bool,
    /// When the person holding control went away (a reload, a closed tab), until someone holds it again: a viewer
    /// opening takes it back if the agent has not used the session since.
    pub lost_at: Option<Instant>,
    pub network: Network,
    pub redactions: Redactions,
    /// Why the session failed (see `coded`): it is stopped, or its stop is to be retried.
    pub failed: Option<crate::coded::Coded>,
    pub tickets: HashMap<[u8; FILE_TICKET], Ticket>,
    /// Since when no viewer has been connected (from the start, until the first one comes); none while one is.
    pub unwatched_since: Option<Instant>,
    /// The lease epoch while the agent holds control, none while a person does: the agent's files follow it (see
    /// `agent_files`).
    pub files_lease: watch::Sender<Option<u32>>,
    /// What the agent asked a person to do (see `person`), until a person who held control gives it back or the
    /// administrator dismisses it.
    pub help: Option<Help>,
    /// A person held control since the agent was last told: its next call is told the page may have changed.
    pub person_acted: bool,
    /// A person skipped the agent's request since it was last told: its next call is told to go on without them.
    pub person_skipped: bool,
    /// The browser closed a new tab as it opened, for the session already kept this many (`BROWSER_MAX_TABS`), since
    /// the agent was last told: its next call is told why the tab did not open.
    pub tab_refused: Option<u16>,
    /// A tab's page crashed since the agent was last told, and whether any did because the browser reached its memory
    /// limit: its next call is told, and how to go on.
    pub tab_crashed: Option<bool>,
    /// It started again after the admin was stopped under it (see `resume`), since the agent was last told: its next
    /// call is told that its pages were loaded again.
    pub resumed: bool,
    /// Whether the agent waits for a person now: one holds control, or the agent's request is open (see `person`).
    pub waits: watch::Sender<bool>,
}

/// An agent's request for a person (see `person`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Help {
    /// `login`, `captcha`, `confirm` or `other`.
    pub reason: &'static str,
    /// What the agent says it needs, at most `person::MAX_MESSAGE` characters; may be empty.
    pub message: String,
    /// When it asked, in Unix milliseconds.
    pub since: u64,
}

#[cfg(test)]
impl Viewer {
    /// A viewer for a test, of login `a`, and what it is sent.
    pub fn test() -> (Viewer, mpsc::Receiver<ToViewer>) {
        let (tx, rx) = mpsc::channel(16);
        let login = crate::auth::key_of("a");
        let lease = watch::Sender::new((0, LeaseHolder::Agent));
        (
            Viewer {
                login,
                token: "t".into(),
                tx,
                usage: watch::Sender::new(false),
                lease,
                wake: Arc::default(),
                stats: ViewerStats::default(),
            },
            rx,
        )
    }
}

impl State {
    /// Whether `viewer` holds control at `epoch`: the one rule every lease-bound message, ticket, and download obeys.
    pub fn holds(&self, viewer: u64, epoch: u32) -> bool {
        self.holder == Some(viewer) && self.lease_epoch == epoch
    }
}

/// Moves on whenever what the lists of sessions show may have changed: what `updates` tells the pages. One admin runs per
/// process, and everything that changes a list goes through here (see its callers, and `api`'s layer for the requests).
static LISTS: std::sync::LazyLock<watch::Sender<u64>> = std::sync::LazyLock::new(|| watch::Sender::new(0));

pub fn list_changed() {
    LISTS.send_modify(|changes| *changes = changes.wrapping_add(1));
}

pub fn list_changes() -> watch::Receiver<u64> {
    LISTS.subscribe()
}

/// Who a session belongs to, and who asks for one: each session is started by one of them and the server records which.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// The administrator, by their login: outside the demo.
    Admin,
    /// An agent token, by its id (see `tokens`).
    Token(u64),
    /// Every client of the local MCP socket (`admin mcp`, see `local`), together: one principal with exactly a token's
    /// rights, shared by everyone who can run a command in the admin's container.
    Local,
    /// A demo visitor, by their login.
    Visitor(LoginKey),
    /// A session's chat (see `chat`), by that session's id and which chat of it: it reaches that session and nothing
    /// else, for as long as that chat runs.
    Chat([u8; 12], u64),
}

pub struct Session {
    pub id: String,
    pub url: String,
    pub devtools: bool,
    /// The host's loopback port its Chrome's DevTools is published on, when it asked for CDP (see `service::start`).
    pub cdp_port: Option<u16>,
    /// The egress the session leaves through, by its name when the session started; none is direct.
    pub egress: Option<String>,
    /// That egress's id, which the session holds until it is stopped (see `egresses`).
    pub egress_id: Option<String>,
    /// Who started it (see [`App::reachable`]).
    pub owner: Owner,
    /// What its viewers may do (as it takes effect, see [`Features::effective`]).
    pub features: Features,
    /// The saved profile it started from, if any, which it holds until it is stopped.
    pub profile: Option<crate::profiles::ProfileUse>,
    /// The agents (tokens, the local MCP clients) the administrator let reach it as it started, besides its owner and
    /// those its saved profile allows: for this run alone (see [`App::reachable`]).
    pub allowed: Vec<Owner>,
    /// What it was started with that nothing else of it keeps (see [`Origin`]).
    pub origin: Origin,
    /// Held while it ends, from before its browser's profile is saved until its browser is removed: a second stop waits
    /// for the first rather than removing the browser under its save.
    pub ending: Mutex<()>,
    pub agent: Agent,
    /// Its chat, while it has one (see `chat`).
    pub chat: std::sync::Mutex<Option<crate::chat::Chat>>,
    /// Held through one `inspect_page`: the browser reads one at a time, and another would end the one under way.
    pub inspecting: Arc<tokio::sync::Mutex<()>>,
    pub state: std::sync::Mutex<State>,
    /// Serializes takeovers and give-backs.
    pub control: Mutex<()>,
    /// Viewer connections taken or being upgraded (the demo bounds them per session).
    pub places: Arc<std::sync::atomic::AtomicUsize>,
    /// Set once the session is stopped: every relay of it ends, even one blocked writing to a viewer that stopped
    /// reading.
    pub ended: watch::Sender<bool>,
    /// The stream settings every viewer's relay gives the display on its link.
    pub settings: watch::Sender<Settings>,
    /// The agent's files (see `agent_files`).
    pub files: std::sync::Mutex<crate::agent_files::Files>,
    /// What its agent did on screen, when it is recorded (see `replay`).
    pub recording: Option<Arc<crate::replay::Recording>>,
    /// The controller's last inspection of its containers, and when it answered (see [`Session::containers`]).
    inspection: Arc<Mutex<Option<(Instant, Value)>>>,
}

/// What a session was started with that nothing else of it keeps, for the admin to start it again after it was stopped
/// itself (see `resume`).
#[derive(Clone, Debug, Default)]
pub struct Origin {
    pub cdp: bool,
    pub kiosk: bool,
    pub lane: Option<u8>,
    /// Its screen's size as it started.
    pub size: (u32, u32),
    /// What its screen refreshes at while nobody watches (see `service::Start`).
    pub idle_fps: u8,
    /// Its browser's languages, when its start gave them.
    pub languages: Option<Vec<String>>,
    /// Started for its agent (see [`Session::started_by_agent`]).
    pub for_agent: bool,
    /// What its egress keeps one exit address by: its saved session's id, or the id it first had.
    pub route: String,
    /// The ids it had before the admin was stopped under it, oldest first: none for a session that never started again.
    pub was: Vec<String>,
}

/// The first and the longest wait between attempts to remove what earlier runs left.
const CLEANUP_RETRY_FIRST: Duration = Duration::from_millis(500);
const CLEANUP_RETRY_MAX: Duration = Duration::from_secs(5);

/// How long after an agent last used a session a viewer opened on it watches rather than holding control at once (see
/// [`Session::admit`]). Long enough for an agent's turn between two calls (a model reading the page: seconds, and tens of
/// them while it reasons), as taking control from an agent at work stops its calls until the person gives control back,
/// while opening as a watcher costs the person one click.
pub const AGENT_RECENT: Duration = Duration::from_secs(30);

/// How long one inspection of a session's containers answers every stats request.
const INSPECTION_FRESH: Duration = Duration::from_secs(2);

/// Why a viewer's stream is closed when its login ended.
pub const ENDED: &str = "the login ended";

/// Why a viewer's stream is closed when its demo visit was closed for one opened in another tab or browser (the
/// client tells it apart by its WebSocket close code, [`MOVED_CODE`]).
pub const MOVED: &str = "the demo opened in another tab";
pub const MOVED_CODE: u16 = 4001;

impl Session {
    pub fn new(
        id: String,
        url: String,
        devtools: bool,
        egress: Option<String>,
        owner: Owner,
        features: Features,
        agent: Agent,
    ) -> Session {
        Session {
            agent,
            id,
            url,
            devtools,
            cdp_port: None,
            egress,
            egress_id: None,
            owner,
            features: features.effective(),
            profile: None,
            allowed: Vec::new(),
            origin: Origin::default(),
            ending: Mutex::new(()),
            state: std::sync::Mutex::new(State {
                viewers: HashMap::new(),
                lease_epoch: 1,
                holder: None,
                agent_terminated: false,
                agent_last: false,
                lost_at: None,
                network: Network::default(),
                redactions: Redactions::default(),
                failed: None,
                tickets: HashMap::new(),
                unwatched_since: Some(Instant::now()),
                files_lease: watch::Sender::new(Some(1)),
                help: None,
                person_acted: false,
                person_skipped: false,
                tab_refused: None,
                tab_crashed: None,
                resumed: false,
                waits: watch::Sender::new(false),
            }),
            files: std::sync::Mutex::default(),
            recording: None,
            control: Mutex::new(()),
            places: Arc::default(),
            ended: watch::Sender::new(false),
            settings: watch::Sender::new(Settings::default()),
            chat: std::sync::Mutex::new(None),
            inspecting: Arc::new(tokio::sync::Mutex::new(())),
            inspection: Arc::new(Mutex::new(None)),
        }
    }

    /// A session for a test, of `owner` and with `features`, at https://example.com/, whose controller answers nothing.
    #[cfg(test)]
    pub fn test(id: &str, owner: Owner, features: Features) -> Session {
        let controller = Controller::new("/nonexistent".into());
        let agent = Agent::new(id.into(), controller, "/nonexistent/display.sock".into());
        Session::new(id.into(), "https://example.com/".into(), false, None, owner, features, agent)
    }

    /// Its containers as the controller inspected them at most [`INSPECTION_FRESH`] ago. One inspection runs at a time
    /// however many viewers poll, so polling never fills the controller's connections. The one that refreshes runs as
    /// its own task, holding the cache: a poll that disconnects never cancels it while the controller still works on it
    /// (the next poll would start another), and polls only wait, without a task each.
    pub async fn containers(&self, controller: &Controller) -> Value {
        let mut cached = self.inspection.clone().lock_owned().await;
        if let Some((_, value)) = cached.as_ref().filter(|(at, _)| at.elapsed() < INSPECTION_FRESH) {
            return value.clone();
        }
        let (id, controller) = (self.id.clone(), controller.clone());
        let refreshed = tokio::spawn(async move {
            let value = controller.inspect_session(&id).await.unwrap_or_else(|e| json!({"error": e}));
            *cached = Some((Instant::now(), value.clone()));
            value
        });
        refreshed.await.unwrap_or_else(|_| json!({"error": "the inspection failed"}))
    }

    /// Tells every viewer who holds control now, replacing what it was told before and has not passed on yet.
    pub fn announce(state: &State) {
        list_changed();
        state.files_lease.send_replace(state.holder.is_none().then_some(state.lease_epoch));
        state.waits.send_replace(state.holder.is_some() || state.help.is_some());
        for (id, viewer) in &state.viewers {
            let holder = match state.holder {
                None => LeaseHolder::Agent,
                Some(h) if h == *id => LeaseHolder::You,
                Some(_) => LeaseHolder::Other,
            };
            viewer.lease.send_replace((state.lease_epoch, holder));
        }
    }

    /// Gives the lease to `holder` (a viewer, which must be one of `state.viewers`, or the agent) at a new epoch, and
    /// returns the epoch; giving it back to the agent while the agent holds it changes nothing. Whatever the previous
    /// holder typed is a finished run, so the agent never acts with it unredacted. The display moves its own epoch on
    /// when the holder's link closes; stay ahead of it.
    pub fn set_holder(state: &mut State, holder: Option<u64>) -> u32 {
        if state.holder.is_none() && holder.is_none() {
            return state.lease_epoch;
        }
        state.redactions.boundary();
        state.lease_epoch += 2;
        state.holder = holder;
        if holder.is_some() {
            state.agent_last = false;
            state.lost_at = None;
            state.person_acted = true;
        }
        Session::announce(state);
        state.lease_epoch
    }

    /// Adds `viewer`, of `login`, to the session's viewers and settles who holds control as it opens: it holds control at
    /// once if nobody holds it, control was not last the agent's by choice (`agent_last`), no takeover or give-back is
    /// under way, the session is neither stopping nor failed, its login is live, and no agent is using the session (see
    /// `Agent::claim_if_idle`, [`AGENT_RECENT`]; after a holder went away, any use since); otherwise it
    /// watches, told who holds control, as when it took no part. Both under the state lock, so the first lease the
    /// viewer is told is this outcome.
    pub fn admit(&self, app: &App, viewer: u64, entry: Viewer) {
        let login = entry.login;
        let mut state = self.state.lock().unwrap();
        state.viewers.insert(viewer, entry);
        if state.viewers.len() == 1 {
            self.agent.timeline.push("watch", json!({"watching": true}));
        }
        state.unwatched_since = None;
        // Takeovers and give-backs hold `control` across their waits: one under way decides for itself.
        let serial = self.control.try_lock();
        let free = serial.is_ok()
            && state.holder.is_none()
            && !state.agent_last
            && state.failed.is_none()
            && !*self.ended.borrow();
        // After the holder went away, only the agent's use since then keeps the control the person had.
        let quiet_since = state.lost_at.or_else(|| Instant::now().checked_sub(AGENT_RECENT));
        if free && app.auth.lock().unwrap().is_live(&login) && self.agent.claim_if_idle(quiet_since) {
            let epoch = Session::set_holder(&mut state, Some(viewer));
            self.agent.timeline.push("control", json!({"to": "person", "reason": "opened"}));
            tracing::info!(session = %self.id, viewer, epoch, "control granted as the viewer opened");
        } else {
            Session::announce(&state);
        }
    }

    /// Gives control back to the agent, by the person's choice: a viewer opening later watches (`agent_last`).
    pub fn give_back(state: &mut State) {
        Session::set_holder(state, None);
        state.agent_last = true;
    }

    /// Closes the agent's open request for a person, if any: `done` (a person who held control gave it back, or went
    /// away), `dismissed` (the administrator skipped it: the agent is told to go on without them) or `withdrawn` (the agent's next request replaced it).
    pub fn close_help(&self, state: &mut State, how: &str) {
        if state.help.take().is_some() {
            list_changed();
            self.agent.timeline.push("help", json!({"state": how}));
            Session::announce(state);
        }
    }

    /// Where its chat works in its account's home (see `chat`): its saved session's place, or its own from the id it
    /// first had, which a session that starts again after the admin was stopped keeps, so its chat finds the
    /// conversation it had.
    pub fn place(&self) -> &str {
        match &self.profile {
            Some(profile) => &profile.id,
            None if self.origin.route.is_empty() => &self.id,
            None => &self.origin.route,
        }
    }

    /// Marks the session as started by its agent, which holds control from the start (see `admit`).
    pub fn started_by_agent(&mut self) {
        self.agent.used_now();
        self.state.get_mut().unwrap().agent_last = true;
    }

    /// Revokes the lease because its holder went away (a disconnect, a ping timeout, a logout, an expired login). The
    /// agent may act again, restarted if a takeover killed it.
    pub fn revoke_lost_holder(self: &Arc<Session>, state: &mut State) {
        if state.holder.is_none() {
            return;
        }
        Session::set_holder(state, None);
        self.agent.timeline.push("control", json!({"to": "agent", "reason": "left"}));
        self.close_help(state, "done");
        state.lost_at = Some(Instant::now());
        let session = self.clone();
        tokio::spawn(async move {
            let _serial = session.control.lock().await;
            // A new takeover may have happened meanwhile.
            session.resume_unheld().await;
        });
    }

    /// Lets the agent act again, restarted if a takeover killed it, unless a viewer holds control (then the agent stays
    /// blocked, and whether it must be restarted stays for that holder's give-back). Called under `control`. A failure
    /// is the session's (`failed`), and returned.
    pub async fn resume_unheld(&self) -> Option<crate::coded::Coded> {
        let terminated = {
            let mut state = self.state.lock().unwrap();
            // A stopped session's agent stays blocked.
            if state.holder.is_some() || *self.ended.borrow() {
                return None;
            }
            std::mem::take(&mut state.agent_terminated)
        };
        let why =
            crate::coded::Coded::new(crate::coded::Code::ServerFailed, self.agent.resume(terminated).await.err()?);
        self.state.lock().unwrap().failed = Some(why.clone());
        list_changed();
        Some(why)
    }

    /// The viewer of `login` the client names `token`. A reconnect reuses its token while the connection it replaces
    /// may linger until its relay ends: the newest (viewer ids only grow) is the one the client now shows.
    pub fn viewer_by_token(state: &State, login: LoginKey, token: &str) -> Option<u64> {
        state.viewers.iter().filter(|(_, v)| v.login == login && v.token == token).map(|(id, _)| *id).max()
    }
}

impl App {
    /// The admin's state, with no session yet.
    pub fn new(
        config: Config,
        auth: Auth,
        controller: Controller,
        tokens: crate::tokens::Tokens,
        profiles: crate::profiles::Profiles,
        egresses: crate::egresses::Egresses,
        agent_files: crate::agent_files::Policies,
    ) -> Arc<App> {
        let chat_accounts = crate::chat::Accounts::empty(&config.state_dir);
        let replay_quality = crate::replay::ReplayQualities::empty(&config.state_dir);
        let replays = crate::replay::Store::open(&config.state_dir);
        let resumes = if config.demo.is_some() {
            crate::resume::Resumes::none(&config.state_dir)
        } else {
            crate::resume::Resumes::open(&config.state_dir)
        };
        let udp = config.udp.clone().map(crate::udp::Udp::new);
        let notify = crate::notify::Notifier::load(&config.state_dir, config.demo.is_some());
        let mut config = config;
        let passkeys = Arc::new(crate::passkeys::Passkeys::new(config.passkey_vault.take(), &config.state_dir));
        Arc::new(App {
            notify,
            passkeys,
            udp,
            config,
            auth: std::sync::Mutex::new(auth),
            controller,
            sessions: std::sync::Mutex::default(),
            starting: std::sync::atomic::AtomicUsize::new(0),
            stopping: std::sync::atomic::AtomicBool::new(false),
            next_viewer: AtomicU64::new(0),
            downloads: Arc::default(),
            demo_visits: crate::demo::Visits::default(),
            tokens: std::sync::Mutex::new(tokens),
            chat_accounts: std::sync::Mutex::new(chat_accounts),
            chats_running: std::sync::Mutex::default(),
            chat_changes: Mutex::new(()),
            profiles: std::sync::Mutex::new(profiles),
            egresses: std::sync::Mutex::new(egresses),
            agent_files: std::sync::Mutex::new(agent_files),
            replay_quality: std::sync::Mutex::new(replay_quality),
            runs: crate::timeline::Runs::default(),
            replays: Arc::new(replays),
            resumes,
        })
    }

    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        self.sessions.lock().unwrap().get(id).cloned()
    }

    /// Who a login is: in the demo a visitor, anywhere else the administrator.
    pub fn principal(&self, login: LoginKey) -> Owner {
        if self.config.demo.is_some() { Owner::Visitor(login) } else { Owner::Admin }
    }

    /// Whether `who` may still act: a token only while it is live. The local socket's clients always may: the socket is
    /// served only when `ADMIN_LOCAL_MCP` is on, which stays as it was for as long as the admin runs.
    pub fn may_act(&self, who: Owner) -> bool {
        match who {
            Owner::Token(id) => self.tokens.lock().unwrap().is_live(id),
            Owner::Chat(id, generation) => {
                self.chats_running.lock().unwrap().get(&id).is_some_and(|(running, _)| *running == generation)
            }
            Owner::Admin | Owner::Local | Owner::Visitor(_) => true,
        }
    }

    /// Whether `who` may reach a session: the administrator every one, a demo visitor only its own, and an agent token or
    /// the local socket's clients its own and, whoever started it, one from a saved profile that allows it now (see
    /// `profiles`). Takes the profiles' lock.
    pub fn reachable(&self, who: Owner, session: &Session) -> bool {
        if let Owner::Chat(id, _) = who {
            return id == session.id.as_bytes();
        }
        who == Owner::Admin
            || who == session.owner
            // A token let into this run reaches it only while it is live: one revoked mid-request reaches it no more.
            || (session.allowed.contains(&who) && self.may_act(who))
            || session.profile.as_ref().is_some_and(|p| self.profiles.lock().unwrap().allows(who, &p.id))
    }

    /// The relay of the viewer a direct path's ticket was issued to, while it is still connected and its login live.
    pub fn udp_viewer(&self, ticket: &crate::udp::Ticket) -> Option<mpsc::Sender<ToViewer>> {
        let session = self.session(&ticket.session)?;
        let state = session.state.lock().unwrap();
        let viewer = state.viewers.get(&ticket.viewer)?;
        self.auth.lock().unwrap().is_live(&viewer.login).then(|| viewer.tx.clone())
    }

    /// A session as `who` may reach it (see [`App::reachable`]).
    pub fn session_for(&self, who: Owner, id: &str) -> Option<Arc<Session>> {
        self.session(id).filter(|s| self.reachable(who, s))
    }

    /// Why `who` reaches no session under `id`, when one that ran under it was kept as the admin was stopped (see
    /// `resume`): it waits for the administrator's password (whom the webhook then tells, for anyone else's asking) or,
    /// once that came, for a place; or it runs again as another session, named only to who reaches that one. None for
    /// any other id.
    pub fn gone(&self, who: Owner, id: &str) -> Option<crate::coded::Coded> {
        use crate::coded::{Code, Coded};
        match self.resumes.was(id)? {
            // The password came, and it found no place yet: it starts as one frees.
            crate::resume::Was::Waiting if self.replays.unlocked() => {
                let why = "this session was running when the server was restarted, and starts again as soon as the \
                    server has a place for it: it runs as many sessions as it may now";
                Some(Coded::new(Code::SessionWaits, why))
            }
            crate::resume::Was::Waiting => {
                if who != Owner::Admin {
                    self.notify.send(crate::notify::Event::UnlockNeeded, None);
                }
                let why = "this session was running when the server was restarted, and starts again once the \
                    administrator enters their password";
                Some(Coded::new(Code::SessionWaits, why))
            }
            crate::resume::Was::Resumed(now) => {
                self.session_for(who, &now)?;
                let why = format!(
                    "this session was started again after the server was restarted, as session {now}: use that id. Its \
                     pages were loaded again, so read its window before acting"
                );
                Some(Coded::new(Code::SessionResumed, why).with("session", now))
            }
        }
    }

    /// Removes every session container, volume, and network an earlier run of this installation left, then their
    /// stream directories. It retries until the controller confirms the removal: at startup its socket may not be up
    /// yet, and a session left running would be listed nowhere, out of reach of every stop.
    pub async fn clean_up_earlier_runs(&self) {
        let mut wait = CLEANUP_RETRY_FIRST;
        loop {
            match self.controller.cleanup().await {
                Ok(report) => {
                    tracing::info!(%report, "removed what earlier runs left behind");
                    break;
                }
                Err(why) => {
                    tracing::warn!(%why, retry_in = ?wait, "removing what earlier runs left failed; retrying");
                    tokio::time::sleep(wait).await;
                    wait = (wait * 2).min(CLEANUP_RETRY_MAX);
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(&self.config.streams_dir) {
            for entry in entries.flatten() {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    }

    /// Closes every stream of a login that ended, saying `why` ([`ENDED`] but for a demo visit), revoking any lease it
    /// held.
    pub fn end_login(&self, login: LoginKey, why: &'static str) {
        for session in self.sessions.lock().unwrap().values() {
            let mut state = session.state.lock().unwrap();
            let held = state.holder.is_some_and(|h| state.viewers.get(&h).is_some_and(|v| v.login == login));
            if held {
                session.revoke_lost_holder(&mut state);
            }
            for viewer in state.viewers.values().filter(|v| v.login == login) {
                let _ = viewer.tx.try_send(ToViewer::Close(why));
            }
        }
    }
}

/// One of at most `max` places that `counter` counts, given back when dropped. `C` is how the place holds the counter:
/// borrowed, or shared to outlive the request that took it.
pub struct Place<C: std::ops::Deref<Target = std::sync::atomic::AtomicUsize>>(C);

impl<C: std::ops::Deref<Target = std::sync::atomic::AtomicUsize>> Place<C> {
    pub fn take(counter: C, max: usize) -> Option<Place<C>> {
        counter.try_update(Ordering::SeqCst, Ordering::SeqCst, |n| (n < max).then_some(n + 1)).ok()?;
        // Built only once taken: a refused one must give nothing back.
        Some(Place(counter))
    }
}

impl<C: std::ops::Deref<Target = std::sync::atomic::AtomicUsize>> Drop for Place<C> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A place for one session being created, taken under the sessions lock so concurrent creates cannot exceed
/// `max_sessions`; it is given back when dropped.
pub fn reserve(app: &App) -> Option<Place<&std::sync::atomic::AtomicUsize>> {
    let sessions = app.sessions.lock().unwrap();
    // Under the sessions' lock, as the admin's stop sets it: a start either counts before it, or never begins.
    if app.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        return None;
    }
    Place::take(&app.starting, app.config.max_sessions.saturating_sub(sessions.len()))
}

/// An application with no controller behind it, for tests: the demo's (one site) or an ordinary installation's.
#[cfg(test)]
pub fn test_app(demo: bool) -> TestApp {
    test_app_with(demo, Controller::new("/nonexistent".into()))
}

/// A [`test_app`] whose controller is `controller` (a test's fake one).
#[cfg(test)]
pub fn test_app_with(demo: bool, controller: Controller) -> TestApp {
    let state_dir = crate::private::test_dir("app");
    let demo =
        demo.then(|| crate::demo::Demo { seconds: 60, sites: vec![("one".into(), "https://one.bench/".into())] });
    let config = Config {
        origin: "https://localhost:9443".into(),
        static_dir: state_dir.join("static"),
        static_path: "/".into(),
        sdk_dir: state_dir.join("sdk"),
        streams_dir: state_dir.join("streams"),
        width: 1280,
        height: 800,
        locale: Locale { timezone: "UTC".into(), languages: vec!["en-US".into()] },
        max_sessions: 4,
        max_fps: 60,
        max_idle_fps: 60,
        local_mcp: demo.is_none(),
        udp: None,
        release: None,
        passkey_vault: None,
        demo,
        frame_ancestors: Vec::new(),
        state_dir: state_dir.to_path_buf(),
    };
    let mut auth = Auth::load(&state_dir, config.demo.is_none()).unwrap();
    auth.offer_passkeys(&config.origin);
    let tokens = crate::tokens::Tokens::load(&state_dir).unwrap();
    let profiles = crate::profiles::Profiles::load(&state_dir).unwrap();
    let egresses = crate::egresses::Egresses::load(&state_dir).unwrap();
    let agent_files = crate::agent_files::Policies::load(&state_dir).unwrap();
    let app = App::new(config, auth, controller, tokens, profiles, egresses, agent_files);
    TestApp { app, _state: state_dir }
}

/// A [`test_app`], with the state directory it removes once dropped.
#[cfg(test)]
pub struct TestApp {
    app: Arc<App>,
    _state: crate::private::TestDir,
}

#[cfg(test)]
impl std::ops::Deref for TestApp {
    type Target = Arc<App>;
    fn deref(&self) -> &Arc<App> {
        &self.app
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_administrator_reaches_every_session_and_a_token_or_a_visitor_only_its_own() {
        let app = test_app(false);
        let session = |owner| Session::test("abc", owner, Features::default());
        let login = crate::auth::key_of("visitor");
        let (mine, other, visit) = (session(Owner::Token(1)), session(Owner::Admin), session(Owner::Visitor(login)));
        let local = session(Owner::Local);
        for s in [&mine, &other, &visit, &local] {
            assert!(app.reachable(Owner::Admin, s), "the administrator takes over, watches and stops any");
        }
        assert!(app.reachable(Owner::Token(1), &mine));
        assert!(!app.reachable(Owner::Token(2), &mine), "another token never reaches it");
        assert!(!app.reachable(Owner::Token(1), &other) && !app.reachable(Owner::Token(1), &visit));
        assert!(!app.reachable(Owner::Token(1), &local), "a token never reaches a local client's session");
        let beside = Session::test("aaaaaaaaaaaa", Owner::Admin, Features::default());
        let chat = Owner::Chat(*b"aaaaaaaaaaaa", 1);
        assert!(app.reachable(chat, &beside), "a chat reaches the session it is beside");
        assert!(!app.reachable(chat, &other) && !app.reachable(chat, &mine), "and no other");
        assert!(app.reachable(Owner::Local, &local), "the local clients reach their own");
        for s in [&mine, &other, &visit] {
            assert!(!app.reachable(Owner::Local, s), "and nothing else");
        }
        assert!(app.reachable(Owner::Visitor(login), &visit) && !app.reachable(Owner::Visitor(login), &other));
        assert_eq!(app.principal(login), Owner::Admin);
        assert_eq!(test_app(true).principal(login), Owner::Visitor(login), "in the demo a login is a visitor");
    }

    #[test]
    fn whoever_a_saved_profile_allows_reaches_its_run_whoever_started_it_and_only_while_it_allows_them() {
        let app = test_app(false);
        let kek = crate::keys::derive("correct horse battery", &[1; crate::keys::SALT]);
        let id = app.profiles.lock().unwrap().create("x.com", Some(&kek)).unwrap()["id"].as_str().unwrap().to_owned();
        let allow = |allowed: &[String]| app.profiles.lock().unwrap().update(&id, None, Some(allowed)).unwrap();
        allow(&[crate::tokens::id_text(1), "local".into()]);
        // The person resumed it from the admin page.
        let mut resumed = Session::test("aaaaaaaaaaaa", Owner::Admin, Features::default());
        let reserved = app.profiles.lock().unwrap().reserve(Owner::Admin, &id, &resumed.id, Some(&kek));
        resumed.profile = Some(reserved.unwrap());
        let resumed = Arc::new(resumed);
        let fresh = Arc::new(Session::test("bbbbbbbbbbbb", Owner::Admin, Features::default()));
        for s in [&resumed, &fresh] {
            app.sessions.lock().unwrap().insert(s.id.clone(), s.clone());
        }
        let reached = |who| crate::service::sessions_of(&app, who).iter().map(|s| s.id.clone()).collect::<Vec<_>>();
        for who in [Owner::Token(1), Owner::Local] {
            assert_eq!(
                reached(who),
                std::slice::from_ref(&resumed.id),
                "{who:?} reaches the run of a saved session it may resume"
            );
            assert!(app.session_for(who, &resumed.id).is_some());
            assert!(app.session_for(who, &fresh.id).is_none(), "but no session from no saved one");
        }
        let visitor = Owner::Visitor(crate::auth::key_of("visitor"));
        for who in [Owner::Token(2), visitor] {
            assert!(!app.reachable(who, &resumed), "{who:?}, whom it does not allow, never does");
        }
        assert_eq!(reached(Owner::Admin).len(), 2, "the administrator reaches both, as ever");
        allow(&["local".into()]);
        assert!(!app.reachable(Owner::Token(1), &resumed), "taken off its list, a token no longer reaches it");
        assert!(app.reachable(Owner::Local, &resumed));
    }

    #[test]
    fn a_token_may_act_only_while_it_is_live() {
        let app = test_app(false);
        let (listed, token) = app.tokens.lock().unwrap().create("agent").unwrap();
        let id = crate::tokens::parse_id(listed["id"].as_str().unwrap()).unwrap();
        assert!(app.may_act(Owner::Token(id)) && app.may_act(Owner::Admin) && app.may_act(Owner::Local));
        app.tokens.lock().unwrap().revoke(id).unwrap().unwrap();
        assert!(!app.may_act(Owner::Token(id)));
        assert_eq!(app.tokens.lock().unwrap().authenticate(&token), None);
    }

    fn session() -> (Session, Controller) {
        (Session::test("abc", Owner::Admin, Features::default()), Controller::new("/nonexistent".into()))
    }

    #[tokio::test]
    async fn a_fresh_inspection_answers_without_asking_the_controller_again() {
        let (session, controller) = session();
        let first = session.containers(&controller).await;
        assert!(first.get("error").is_some(), "no controller here");
        *session.inspection.lock().await = Some((Instant::now(), json!({"cached": true})));
        assert_eq!(session.containers(&controller).await, json!({"cached": true}));
        *session.inspection.lock().await = Some((Instant::now() - INSPECTION_FRESH, json!({"cached": true})));
        assert!(session.containers(&controller).await.get("error").is_some(), "a stale one is asked for again");
    }

    #[test]
    fn a_takeover_from_another_viewer_ends_the_previous_holder_s_typed_run() {
        let session = session().0;
        let mut state = session.state.lock().unwrap();
        let (viewer, _rx) = Viewer::test();
        state.viewers.insert(2, viewer);
        state.holder = Some(1);
        state.redactions.typed("hunter2-wifi");
        let epoch = Session::set_holder(&mut state, Some(2));
        assert_eq!((state.holder, state.lease_epoch, epoch), (Some(2), 3, 3));
        state.redactions.typed("note");
        state.redactions.boundary();
        let page = state.redactions.applied(json!("hunter2-wifi"));
        assert_eq!(page, "[redacted]");
    }

    #[test]
    fn a_reconnected_viewer_s_token_names_the_new_connection_while_the_old_lingers() {
        let session = session().0;
        let mut state = session.state.lock().unwrap();
        for id in [7, 3, 9, 5] {
            state.viewers.insert(id, Viewer::test().0);
        }
        let login = crate::auth::key_of("a");
        assert_eq!(Session::viewer_by_token(&state, login, "t"), Some(9));
        assert_eq!(Session::viewer_by_token(&state, crate::auth::key_of("b"), "t"), None, "another login's never");
    }

    #[test]
    fn a_lease_change_reaches_a_viewer_whose_queue_is_full() {
        let session = session().0;
        let mut state = session.state.lock().unwrap();
        let (viewer, _rx) = Viewer::test();
        while viewer.tx.try_send(ToViewer::Close(ENDED)).is_ok() {}
        let mut lease = viewer.lease.subscribe();
        state.viewers.insert(1, viewer);
        let epoch = Session::set_holder(&mut state, Some(1));
        assert_eq!(*lease.borrow_and_update(), (epoch, LeaseHolder::You));
        Session::set_holder(&mut state, None);
        assert_eq!(*lease.borrow_and_update(), (epoch + 2, LeaseHolder::Agent));
    }

    #[tokio::test]
    async fn a_takeover_before_the_lost_holder_s_resume_keeps_the_agent_s_restart_for_its_give_back() {
        let session = Arc::new(session().0);
        let serial = session.control.lock().await;
        {
            let mut state = session.state.lock().unwrap();
            state.holder = Some(1);
            state.agent_terminated = true;
            session.revoke_lost_holder(&mut state);
        }
        // The resume waits for the control lock, which a new takeover holds and leaves with a new holder.
        tokio::task::yield_now().await;
        session.state.lock().unwrap().holder = Some(2);
        drop(serial);
        let _after = session.control.lock().await;
        assert!(session.state.lock().unwrap().agent_terminated, "its give-back must still restart the agent");
    }

    /// An application with a live login, the login, and a session of the administrator's.
    fn watched() -> (TestApp, LoginKey, Session) {
        let app = test_app(false);
        let (cookie, _) = app.auth.lock().unwrap().enroll("correct horse battery").unwrap();
        (app, crate::auth::key_of(&cookie), session().0)
    }

    /// Admits viewer `id` of `login` to `session`, and the holder it was told on opening.
    fn open(app: &App, session: &Session, id: u64, login: LoginKey) -> LeaseHolder {
        let (mut viewer, _rx) = Viewer::test();
        viewer.login = login;
        let mut lease = viewer.lease.subscribe();
        session.admit(app, id, viewer);
        assert!(lease.has_changed().unwrap(), "it is told the lease as it opens");
        lease.borrow_and_update().1
    }

    #[test]
    fn a_viewer_opening_a_session_nobody_holds_and_no_agent_uses_holds_control_at_once() {
        let (app, login, session) = watched();
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::You, "its first lease says so");
        let state = session.state.lock().unwrap();
        assert_eq!((state.holder, state.lease_epoch), (Some(1), 3));
        assert!(session.agent.is_blocked(), "holding control blocks the agent");
    }

    #[test]
    fn a_viewer_opening_while_the_agent_uses_the_session_watches() {
        // The agent started it, has a call on it, or ended one just now.
        let (app, login, session) = watched();
        session.agent.used_now();
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);
        assert!(session.state.lock().unwrap().holder.is_none() && !session.agent.is_blocked(), "the agent goes on");
        let (_, _, session) = watched();
        let turn = session.agent.place().unwrap();
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);
        drop(turn);
        assert_eq!(open(&app, &session, 2, login), LeaseHolder::Agent);
        assert!(session.state.lock().unwrap().holder.is_none() && !session.agent.is_blocked());
    }

    #[tokio::test]
    async fn a_viewer_opening_finds_control_where_it_was_left() {
        // Given back to the agent, it stays the agent's however long the agent has been quiet.
        let (app, login, session) = watched();
        open(&app, &session, 1, login);
        Session::give_back(&mut session.state.lock().unwrap());
        assert_eq!(open(&app, &session, 2, login), LeaseHolder::Agent, "a reload does not take it");
        assert!(session.state.lock().unwrap().holder.is_none());
        // Started by its agent, the same.
        let (app, login, mut session) = watched();
        session.started_by_agent();
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);

        // A person's control, lost to a reload, is theirs again while the agent has not used the session since, even
        // when the agent tried just before (its refused calls count as use)...
        let (app, login, session) = watched();
        let session = Arc::new(session);
        open(&app, &session, 1, login);
        session.agent.used_now();
        session.revoke_lost_holder(&mut session.state.lock().unwrap());
        assert_eq!(open(&app, &session, 2, login), LeaseHolder::You);
        // ...and the agent's once it has.
        session.revoke_lost_holder(&mut session.state.lock().unwrap());
        session.agent.used_now();
        assert_eq!(open(&app, &session, 3, login), LeaseHolder::Agent);
    }

    #[tokio::test]
    async fn a_viewer_opening_while_control_is_held_changing_hands_or_ending_watches() {
        let (app, login, session) = watched();
        open(&app, &session, 1, login);
        assert_eq!(open(&app, &session, 2, login), LeaseHolder::Other, "never taken from another viewer");
        assert_eq!(session.state.lock().unwrap().holder, Some(1));
        // A takeover or a give-back under way decides for itself.
        let (_, _, session) = watched();
        let serial = session.control.lock().await;
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);
        drop(serial);
        // A stopping or failed session, and a login that ended.
        let (_, _, session) = watched();
        session.ended.send_replace(true);
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);
        let (_, _, session) = watched();
        session.state.lock().unwrap().failed =
            Some(crate::coded::Coded::new(crate::coded::Code::ServerFailed, "failed"));
        assert_eq!(open(&app, &session, 1, login), LeaseHolder::Agent);
        let (_, _, session) = watched();
        assert_eq!(open(&app, &session, 1, crate::auth::key_of("ended")), LeaseHolder::Agent);
        assert!(session.state.lock().unwrap().holder.is_none() && !session.agent.is_blocked());
    }

    #[tokio::test]
    async fn a_stopped_session_s_agent_is_not_resumed() {
        let session = session().0;
        session.agent.detach();
        session.ended.send_replace(true);
        session.resume_unheld().await;
        assert!(session.agent.is_blocked());
    }

    #[tokio::test]
    async fn the_agent_resumes_only_while_no_viewer_holds_control() {
        let session = session().0;
        let _serial = session.control.lock().await;
        {
            let mut state = session.state.lock().unwrap();
            state.holder = Some(2);
            state.agent_terminated = true;
        }
        session.resume_unheld().await;
        {
            let state = session.state.lock().unwrap();
            assert!(state.agent_terminated && state.failed.is_none(), "the holder's give-back restarts the agent");
        }
        session.state.lock().unwrap().holder = None;
        session.resume_unheld().await;
        let state = session.state.lock().unwrap();
        // No controller here: the restart is attempted, and its failure stops the session.
        assert!(!state.agent_terminated && state.failed.is_some(), "the agent is restarted once nobody holds control");
    }
}
