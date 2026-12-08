//! Passkeys for agents: an agent signs in to a site with a passkey, or registers one there, through the installation's
//! passkey vault, a small HTTPS service whoever runs easi.run provides (`ADMIN_PASSKEY_VAULT`, see
//! `docs/passkeys.md`). easi.run keeps no passkey: for one sign-in or one registration, the vault's passkey goes into
//! a virtual authenticator of the page that shows (the browser's launcher, over its private DevTools pipe, see its
//! `passkey`), and comes out again; a passkey a site registers goes to the vault.
//!
//! The vault decides which passkeys a token may use and whether it may register one: easi.run sends it the token's
//! id (never its secret) and the relying party, and asks it three things, `list`, `get` and `save`. easi.run decides
//! where a passkey may go in: a session the token itself started (so revoking the token stops it, and the passkey with
//! it), without Developer tools (a debugger could read the key), outside the demo, while no person holds control, one
//! at a time, and only into a page of the relying party's (https, its domain or below, which the launcher checks on
//! the page that shows). It stays at most [`PASSKEY_LIFE`], and comes out at once when the agent ends it, a person
//! takes control, the session stops, or the page leaves the relying party; a takeover or a profile's save waits for
//! the browser's word that it is out, and a session whose browser never says so is stopped (see
//! `Agent::quiesce`).
//!
//! The counter: a passkey whose vault record has none (0, as synced passkeys do) goes in without one, so the person's
//! own devices keep using it beside easi.run. One with a counter (each passkey a site registered through easi.run)
//! starts past the highest one easi.run gave it, kept in `passkey-counters.json`, past its record's, and past a floor
//! that grows with the clock (which makes a lost state directory unlikely to give a site a counter it already saw): a
//! range is reserved there before it goes in, and the passkey comes out once it signed that many times, so a crash
//! does not give one twice unless a site had it sign past the range before it came out (the browser signs before it
//! says so); once the browser said it is out, the range not used is given back. One installation uses a counted passkey: two would each give its counter.
//!
//! The private key passes through the admin's memory, the display's, and the browser's while the passkey is in: a
//! browser taken over by a page could read it then. Never in a log line, a tool's answer, the timeline, or a replay.
//!
//! [`PASSKEY_LIFE`]: display_protocol::frame::PASSKEY_LIFE

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use display_protocol::frame::{Link, PASSKEY_ARM_WAIT, PASSKEY_CLEANUP, PASSKEY_LIFE, Sealed};
use http_body_util::{BodyExt, Full, Limited};
use hyper::body::Bytes;
use serde_json::{Value, json};
use zeroize::Zeroize;

use crate::app::{App, Owner, Session};
use crate::display_link::DisplayLink;
use crate::service::Called;

const LIST: &str = "list_passkeys";
const ARM: &str = "arm_passkey";
const STATUS: &str = "passkey_status";
const END: &str = "end_passkey";
const COUNTERS: &str = "passkey-counters.json";
/// How long one request to the vault may take, and the most its answer may hold.
const VAULT_TIMEOUT: Duration = Duration::from_secs(10);
const VAULT_ANSWER: usize = 2 * 1024 * 1024;
const VAULT_AT_ONCE: usize = 4;
/// The largest counters file read back: some 200,000 counted passkeys.
const MAX_COUNTERS: u64 = 16 * 1024 * 1024;
/// The counters reserved before a counted passkey goes in: the most a sign-in may sign with in its time.
const RESERVE: u64 = 1000;
/// The floor a counted passkey's counter starts from, per second since [`EPOCH`]: four, so a floor never trails a
/// counter given a second before (fits a counter's 32 bits until 2060).
const FLOOR_PER_SECOND: u64 = 4;
const EPOCH: u64 = 1_767_225_600; // 2026-01-01T00:00:00Z
/// The longest relying party domain and passkey id taken.
const MAX_RP_ID: usize = 253;
const MAX_ID: usize = 256;
/// The most passkeys of one relying party a listing shows.
const MAX_LISTED: usize = 200;
/// The longest user name or display name taken from the vault, in characters.
const MAX_NAME: usize = 256;

pub fn known(name: &str) -> bool {
    matches!(name, LIST | ARM | STATUS | END)
}

/// The installation's passkey vault: its base URL, the bearer it is called with, and the certificate it is trusted by
/// when not by the public roots.
pub struct Vault {
    base: String,
    token: String,
    ca: Option<PathBuf>,
    /// Requests to the vault at once, at most: each may hold a large answer in memory while it is read.
    asking: tokio::sync::Semaphore,
}

impl Vault {
    /// The vault `ADMIN_PASSKEY_VAULT` names (none when unset), called with `ADMIN_PASSKEY_VAULT_TOKEN` and trusted by
    /// `ADMIN_PASSKEY_VAULT_CA` when set.
    pub fn configured(url: Option<&str>, token: Option<&str>, ca: Option<&str>) -> Result<Option<Vault>, String> {
        let Some(url) = url else {
            return match token.or(ca) {
                Some(_) => Err("ADMIN_PASSKEY_VAULT_TOKEN and ADMIN_PASSKEY_VAULT_CA need ADMIN_PASSKEY_VAULT".into()),
                None => Ok(None),
            };
        };
        crate::notify::valid_url(url).map_err(|_| {
            "ADMIN_PASSKEY_VAULT must be an https:// URL with a host and no user name or password".to_owned()
        })?;
        if url.contains(['?', '#']) {
            return Err("ADMIN_PASSKEY_VAULT is a base URL, without a query or a fragment".into());
        }
        let token = token.ok_or("ADMIN_PASSKEY_VAULT needs ADMIN_PASSKEY_VAULT_TOKEN, the bearer it is called with")?;
        if token.bytes().any(|b| !b.is_ascii_graphic()) {
            return Err("ADMIN_PASSKEY_VAULT_TOKEN must be printable ASCII without spaces".into());
        }
        Ok(Some(Vault {
            base: url.trim_end_matches('/').to_owned(),
            token: token.to_owned(),
            ca: ca.map(PathBuf::from),
            asking: tokio::sync::Semaphore::new(VAULT_AT_ONCE),
        }))
    }

    /// A client for one request: trusting the configured certificate (read now, so it may be replaced while the admin
    /// runs) or the public roots.
    fn client(
        &self,
    ) -> Result<
        hyper_util::client::legacy::Client<
            hyper_rustls::HttpsConnector<hyper_util::client::legacy::connect::HttpConnector>,
            Full<Bytes>,
        >,
        String,
    > {
        use rustls::pki_types::pem::PemObject;
        let builder = hyper_rustls::HttpsConnectorBuilder::new();
        let builder = match &self.ca {
            None => builder.with_webpki_roots(),
            Some(path) => {
                let pem =
                    std::fs::read(path).map_err(|e| format!("ADMIN_PASSKEY_VAULT_CA: {}: {e}", path.display()))?;
                let mut roots = rustls::RootCertStore::empty();
                for cert in rustls::pki_types::CertificateDer::pem_slice_iter(&pem) {
                    let cert = cert.map_err(|_| "ADMIN_PASSKEY_VAULT_CA: not a PEM certificate".to_owned())?;
                    roots.add(cert).map_err(|e| format!("ADMIN_PASSKEY_VAULT_CA: {e}"))?;
                }
                if roots.is_empty() {
                    return Err("ADMIN_PASSKEY_VAULT_CA holds no certificate".into());
                }
                // ring has no post-quantum key exchange, for which rustls deprecates it; aws-lc-rs, which has, would bring a C
                // toolchain into every image's build.
                #[allow(deprecated)]
                let provider = Arc::new(rustls::crypto::ring::default_provider());
                let config = rustls::ClientConfig::builder_with_provider(provider)
                    .with_safe_default_protocol_versions()
                    .map_err(|e| e.to_string())?
                    .with_root_certificates(roots)
                    .with_no_client_auth();
                builder.with_tls_config(config)
            }
        };
        let https = builder.https_only().enable_http1().build();
        Ok(hyper_util::client::legacy::Client::builder(hyper_util::rt::TokioExecutor::new()).build(https))
    }

    /// POSTs `body` to `{base}/v1/passkeys/{what}` and gives its JSON answer, or why there is none. Redirects are not
    /// followed; the answer is read to [`VAULT_ANSWER`] bytes at most.
    async fn ask(&self, what: &str, body: &Value) -> Result<Value, String> {
        self.asked(what, body, false).await
    }

    /// [`Vault::ask`], for a request that holds a private key: the vault's own words of a refusal are not passed on,
    /// as they may quote what was sent.
    async fn ask_quietly(&self, what: &str, body: &Value) -> Result<Value, String> {
        self.asked(what, body, true).await
    }

    async fn asked(&self, what: &str, body: &Value, quiet: bool) -> Result<Value, String> {
        // A save (the only request that holds a key) never waits behind listings: it holds the only copy of a passkey a
        // site may already have taken.
        let _turn = match quiet {
            true => None,
            // Waited for no longer than a request may take: a slow vault never holds the admin's requests up.
            false => Some(
                tokio::time::timeout(VAULT_TIMEOUT, self.asking.acquire())
                    .await
                    .map_err(|_| "the passkey vault is busy: try again in a moment".to_owned())?
                    .map_err(|_| "the passkey vault is not reachable now".to_owned())?,
            ),
        };
        let client = self.client()?;
        let request = hyper::Request::post(format!("{}/v1/passkeys/{what}", self.base))
            .header(hyper::header::CONTENT_TYPE, "application/json")
            .header(hyper::header::ACCEPT, "application/json")
            .header(hyper::header::USER_AGENT, "easi.run")
            .header(hyper::header::AUTHORIZATION, format!("Bearer {}", self.token))
            .body(Full::new(Bytes::from(body.to_string())))
            .map_err(|_| "the passkey vault's URL cannot be asked".to_owned())?;
        let answered = tokio::time::timeout(VAULT_TIMEOUT, async {
            let response = client.request(request).await.map_err(|_| "the passkey vault could not be reached")?;
            let status = response.status();
            let body = Limited::new(response.into_body(), VAULT_ANSWER)
                .collect()
                .await
                .map_err(|_| "the passkey vault's answer was cut or too long")?
                .to_bytes();
            Ok::<_, &str>((status, body))
        })
        .await
        .map_err(|_| format!("the passkey vault did not answer within {} s", VAULT_TIMEOUT.as_secs()))?;
        let (status, body) = answered.map_err(str::to_owned)?;
        let said: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        if !status.is_success() {
            if quiet {
                return Err(format!("the passkey vault refused ({})", status.as_u16()));
            }
            // What the vault said of why, as its own words (bounded): never anything easi.run sent it.
            let why = said["error"].as_str().map(|why| why.chars().take(200).collect::<String>());
            return Err(match why {
                Some(why) => format!("the passkey vault refused ({}): {why}", status.as_u16()),
                None => format!("the passkey vault refused ({})", status.as_u16()),
            });
        }
        if !said.is_object() {
            return Err("the passkey vault's answer is not a JSON object".into());
        }
        Ok(said)
    }
}

/// The highest counter easi.run gave each counted passkey (by relying party and credential id), kept in the state
/// directory.
struct Counters {
    path: PathBuf,
    given: HashMap<String, u64>,
}

impl Counters {
    fn load(state_dir: &Path) -> Counters {
        let path = state_dir.join(COUNTERS);
        // Read whole whatever its size (within MAX_COUNTERS): one counter lost would start past its floor only.
        let read = || -> Result<Option<Vec<u8>>, String> {
            use std::io::Read;
            let file = match std::fs::File::open(&path) {
                Ok(file) => file,
                Err(why) if why.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(why) => return Err(format!("{}: {}", path.display(), why.kind())),
            };
            let mut bytes = Vec::new();
            file.take(MAX_COUNTERS)
                .read_to_end(&mut bytes)
                .map_err(|why| format!("{}: {}", path.display(), why.kind()))?;
            Ok(Some(bytes))
        };
        let given = match read() {
            Ok(Some(bytes)) => crate::private::json(&path, &bytes).unwrap_or_else(|why: String| {
                tracing::warn!(%why, "passkey counters could not be read; each counted passkey starts past its floor");
                HashMap::new()
            }),
            Ok(None) => HashMap::new(),
            Err(why) => {
                tracing::warn!(%why, "passkey counters could not be read; each counted passkey starts past its floor");
                HashMap::new()
            }
        };
        Counters { path, given }
    }

    /// Keeps `count` for `key`, written to disk before it counts: whether it is.
    fn keep(&mut self, key: &str, count: u64) -> bool {
        let mut given = self.given.clone();
        given.insert(key.to_owned(), count);
        let Ok(bytes) = serde_json::to_vec(&given) else { return false };
        match crate::private::installed(crate::private::replace(&self.path, &bytes)) {
            Ok(true) => {
                self.given = given;
                true
            }
            // In place, but a power loss may undo it: not counted on.
            Ok(false) => {
                self.given = given;
                false
            }
            Err(why) => {
                tracing::warn!(%why, "a passkey's counter could not be kept");
                false
            }
        }
    }
}

/// The floor a counted passkey's counter starts from now.
fn floor(now_seconds: u64) -> u64 {
    now_seconds.saturating_sub(EPOCH) * FLOOR_PER_SECOND
}

/// What the admin keeps of passkeys: the vault, the counters, and the counted passkeys in a browser now.
pub struct Passkeys {
    vault: Option<Vault>,
    counters: Mutex<Counters>,
    in_use: Mutex<HashSet<String>>,
}

impl Passkeys {
    pub fn new(vault: Option<Vault>, state_dir: &Path) -> Passkeys {
        Passkeys { vault, counters: Mutex::new(Counters::load(state_dir)), in_use: Mutex::default() }
    }

    pub fn configured(&self) -> bool {
        self.vault.is_some()
    }
}

/// A counted passkey taken for one operation: its range reserved, and its place among those in use, given back when
/// this goes.
struct Counted {
    passkeys: Arc<Passkeys>,
    key: String,
    seed: u64,
    /// Whether the range reserved may be given back: once the browser said the passkey is out.
    settled: Option<u64>,
}

impl Drop for Counted {
    fn drop(&mut self) {
        let passkeys = &self.passkeys;
        if let Some(highest) = self.settled {
            // The browser said it is out: the counters above the highest it signed with were never given.
            passkeys.counters.lock().unwrap().keep(&self.key, highest.max(self.seed));
        }
        passkeys.in_use.lock().unwrap().remove(&self.key);
    }
}

/// The passkey operation of a session's agent: one at a time, from its reservation (before anything is asked) to its
/// end, and the way the last one ended.
#[derive(Default)]
pub struct Slot {
    state: Mutex<SlotState>,
    /// True from the reservation until the browser said the passkey is out, or never had it (see [`Slot::settle`]):
    /// what keeps the session from changing hands.
    running: tokio::sync::watch::Sender<bool>,
    /// True from the reservation until the operation is done, a registration's save in the vault included.
    busy: tokio::sync::watch::Sender<bool>,
}

#[derive(Default)]
struct SlotState {
    /// The token whose operation it is, and what the agent sees of it.
    owner: Option<u64>,
    status: Value,
    /// An operation ended with nothing saying the passkey is out of the browser: nobody else may take the session,
    /// and no other passkey goes in.
    unconfirmed: bool,
    /// What the agent ends the operation running with (`end_passkey`): its own, so a late end never ends the next.
    end: Option<tokio::sync::watch::Sender<bool>>,
    /// Each operation's number, and the last one done with how it ended: what `end_passkey` waits for is its own.
    generation: u64,
    finished: std::collections::VecDeque<(u64, Value)>,
    /// Counted passkeys whose operation ended unconfirmed: kept in use (and their range reserved) until the session
    /// goes, as its browser may still hold them.
    kept: Vec<Counted>,
}

impl Slot {
    /// Reserves it for `token`'s operation, and gives what tells it the agent ended it: none while another runs, or
    /// after one ended unconfirmed. Called by the agent under its activity lock, so a person granted control meanwhile
    /// is seen (see `Agent::reserve_passkey`).
    pub fn reserve(&self, token: u64) -> Option<tokio::sync::watch::Receiver<bool>> {
        let mut state = self.state.lock().unwrap();
        if *self.busy.borrow() || state.unconfirmed {
            return None;
        }
        self.running.send_replace(true);
        self.busy.send_replace(true);
        let (end, ended) = tokio::sync::watch::channel(false);
        state.generation += 1;
        state.owner = Some(token);
        state.status = json!({"state": "arming"});
        state.end = Some(end);
        Some(ended)
    }

    /// Whether an operation runs, from its reservation until it is done.
    pub fn busy(&self) -> bool {
        *self.busy.borrow()
    }

    /// Whether an operation may have a passkey in the browser now (reserved, putting it in, in, or coming out).
    pub fn active(&self) -> bool {
        *self.running.borrow()
    }

    /// Waits, at most `bound`, for the operation running to be done, a registration's save in the vault included.
    pub async fn done(&self, bound: Duration) {
        let mut busy = self.busy.subscribe();
        let _ = tokio::time::timeout(bound, busy.wait_for(|busy| !busy)).await;
    }

    /// The longest an operation's end may take once the browser said the passkey is out: its save in the vault.
    pub const SAVE_BOUND: Duration = Duration::from_secs(4 * 10 + 5);

    /// Whether an operation ended without the browser's word that the passkey is out.
    pub fn unconfirmed(&self) -> bool {
        self.state.lock().unwrap().unconfirmed
    }

    /// Waits, at most `bound`, for the passkey to be out of the browser (the agent's gate is blocked by then, which
    /// takes it out): whether it is, and none ended unconfirmed.
    pub async fn settle(&self, bound: Duration) -> bool {
        let mut running = self.running.subscribe();
        let ended = tokio::time::timeout(bound, running.wait_for(|running| !running)).await.is_ok();
        ended && !self.unconfirmed()
    }

    fn set(&self, status: Value) {
        self.state.lock().unwrap().status = status;
    }

    /// The browser said the passkey is out, or nothing says so (`unconfirmed`): the session may change hands (or,
    /// unconfirmed, must be stopped to), whatever is left of the operation.
    fn released(&self, unconfirmed: bool) {
        self.state.lock().unwrap().unconfirmed |= unconfirmed;
        self.running.send_replace(false);
    }

    /// The operation is done, as `status` says.
    fn finish(&self, status: Value, unconfirmed: bool) {
        let mut state = self.state.lock().unwrap();
        let generation = state.generation;
        state.finished.push_back((generation, status.clone()));
        if state.finished.len() > 32 {
            state.finished.pop_front();
        }
        state.status = status;
        state.unconfirmed |= unconfirmed;
        state.end = None;
        drop(state);
        self.running.send_replace(false);
        self.busy.send_replace(false);
    }
}

/// A reservation not yet handed to its operation: one dropped on the way (its call cancelled, a vault that failed)
/// ends the operation, nothing put in.
struct Reserved<'a> {
    slot: &'a Slot,
    handed: bool,
}

impl Drop for Reserved<'_> {
    fn drop(&mut self) {
        if !self.handed {
            self.slot.finish(
                json!({"state": "ended", "outcome": "failed", "error": "ended before the passkey went in"}),
                false,
            );
        }
    }
}

/// The agent tools of passkeys, as `GET /api/agent/tools` and MCP list them.
static TOOLS: std::sync::LazyLock<Vec<Value>> = std::sync::LazyLock::new(|| {
    let rp_id = json!({"type": "string", "maxLength": MAX_RP_ID,
        "description": "The site's relying party domain, as its passkeys name it (e.g. example.com for \
            accounts.example.com): the page must be on it or below it, over https."});
    vec![
        json!({
            "name": LIST,
            "description": "List the passkeys the installation's passkey vault lets you use for a site, by id and user \
                name (never their keys), and whether it lets you register a new one there (`register`). Only in a \
                session your token started without Developer tools.",
            "inputSchema": {"type": "object", "properties": {"rp_id": rp_id}, "required": ["rp_id"],
                "additionalProperties": false},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": true},
        }),
        json!({
            "name": ARM,
            "description": format!("Put a passkey in the page that shows, for one sign-in (`id`, from list_passkeys) \
                or one registration (`register`: true, when list_passkeys says you may): once this answers `armed`, \
                click the site's own passkey button (sign in with a passkey, or add a passkey) and read the page. \
                The page must be the site's (https, on `rp_id` or below). easi.run asks the browser to take the passkey \
                out after {} seconds at most, at end_passkey, or once the page leaves the site, and a person taking \
                control has it taken out first; should the browser not confirm it is out, passkey_status says so in \
                `error`: stop the session then. A \
                registration ends by itself once the site made the passkey, which the vault then keeps (see \
                passkey_status for its id). Call end_passkey once the site signed you in.", PASSKEY_LIFE.as_secs()),
            "inputSchema": {"type": "object", "properties": {
                "rp_id": rp_id,
                "id": {"type": "string", "maxLength": MAX_ID, "description": "The passkey to sign in with."},
                "register": {"type": "boolean", "description": "Let the site register a new passkey instead."},
            }, "required": ["rp_id"], "additionalProperties": false},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": false, "openWorldHint": true},
        }),
        json!({
            "name": STATUS,
            "description": "How your passkey operation on this session is: `state` arming, armed or ending, or how it \
                ended (`outcome`: stopped, registered, left (the page left the site), expired, gone, failed...), with \
                `saved_id` for a passkey a registration saved in the vault, and `error` for one that failed.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": true, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
        }),
        json!({
            "name": END,
            "description": "Take your passkey out of the page now (once the site signed you in), and answer how it \
                ended, as passkey_status does. Signing in again later is another arm_passkey.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": false},
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "idempotentHint": true, "openWorldHint": false},
        }),
    ]
});

pub fn tools() -> &'static [Value] {
    &TOOLS
}

/// A tool result holding `value`.
fn done(value: Value) -> Called {
    Called::Done(json!({"content": [{"type": "text", "text": value.to_string()}], "structuredContent": value}))
}

/// The token `who` acts with on `session`, when passkeys may be used there now; else how the call ends.
fn eligible(app: &App, who: Owner, session: &Session) -> Result<u64, Called> {
    let Owner::Token(token) = who else {
        return Err(Called::Failed("passkeys are for agents calling with a token of their own".into()));
    };
    if app.config.demo.is_some() {
        return Err(Called::Failed("not in the demo".into()));
    }
    // A passkey a site registered while the admin stops could be lost with it.
    if app.stopping.load(std::sync::atomic::Ordering::SeqCst) {
        return Err(Called::AdminStopping);
    }
    if !app.passkeys.configured() {
        return Err(Called::Failed("this installation has no passkey vault (ADMIN_PASSKEY_VAULT)".into()));
    }
    if !app.may_act(who) {
        return Err(Called::Revoked);
    }
    if session.owner != who {
        return Err(Called::Failed("passkeys only go into a session your token started".into()));
    }
    // A saved session may be allowed to other tokens, which could then drive the page while the passkey is in.
    if session.profile.is_some() {
        return Err(Called::Failed(
            "passkeys do not go into a session resumed from a saved session, which other tokens may reach: start a \
             fresh one"
                .into(),
        ));
    }
    if session.devtools {
        return Err(Called::Failed(
            "this session runs with Developer tools, where a debugger could read a passkey: start one without".into(),
        ));
    }
    if session.agent.is_blocked() {
        return Err(Called::Controlled);
    }
    Ok(token)
}

/// A relying party domain an agent may name: lowercase, as the launcher takes it.
fn rp_id_of(arguments: &Value) -> Result<String, Called> {
    let rp_id = arguments["rp_id"].as_str().unwrap_or_default().trim().to_ascii_lowercase();
    let valid = !rp_id.is_empty()
        && rp_id.len() <= MAX_RP_ID
        && rp_id.contains('.')
        && !rp_id.starts_with('.')
        && !rp_id.ends_with('.')
        && rp_id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    if valid { Ok(rp_id) } else { Err(Called::Failed("rp_id must be a site's domain, such as example.com".into())) }
}

/// Runs one passkey tool for `who` on `session`.
pub async fn call(app: &App, who: Owner, session: &Session, tool: &str, arguments: Value) -> Called {
    let allowed = |arguments: &Value, names: &[&str]| {
        arguments.as_object().is_none_or(|fields| fields.keys().all(|key| names.contains(&key.as_str())))
    };
    match tool {
        LIST => {
            if !allowed(&arguments, &["rp_id"]) {
                return Called::Failed(format!("{LIST} takes {{rp_id}}"));
            }
            let token = match eligible(app, who, session) {
                Ok(token) => token,
                Err(called) => return called,
            };
            let rp_id = match rp_id_of(&arguments) {
                Ok(rp_id) => rp_id,
                Err(called) => return called,
            };
            match listed(app, token, &rp_id).await {
                Ok((credentials, register)) => {
                    done(json!({"rp_id": rp_id, "credentials": credentials, "register": register}))
                }
                Err(why) => Called::Failed(why),
            }
        }
        ARM => {
            if !allowed(&arguments, &["rp_id", "id", "register"]) {
                return Called::Failed(format!("{ARM} takes {{rp_id, id}} or {{rp_id, register: true}}"));
            }
            arm(app, who, session, &arguments).await
        }
        STATUS | END => {
            if !allowed(&arguments, &[]) {
                return Called::Failed(format!("{tool} takes no arguments"));
            }
            let Owner::Token(token) = who else {
                return Called::Failed("passkeys are for agents calling with a token of their own".into());
            };
            let slot = &session.agent.passkey;
            if slot.state.lock().unwrap().owner != Some(token) {
                return done(json!({"state": "none"}));
            }
            if tool == END {
                // The operation running now, ended, and its own end waited for: never the next one's.
                let mut busy = slot.busy.subscribe();
                let generation = {
                    let state = slot.state.lock().unwrap();
                    if let Some(end) = &state.end {
                        end.send_replace(true);
                    }
                    state.generation
                };
                let mine = |state: &SlotState| {
                    state.finished.iter().find(|(g, _)| *g == generation).map(|(_, status)| status.clone())
                };
                let bound = tokio::time::Instant::now() + PASSKEY_CLEANUP + VAULT_TIMEOUT + Duration::from_secs(10);
                loop {
                    if let Some(status) = mine(&slot.state.lock().unwrap()) {
                        return done(status);
                    }
                    if tokio::time::timeout_at(bound, busy.changed()).await.is_err() {
                        // Its own end did not come in time: said so, never another operation's status.
                        return done(
                            json!({"state": "ending", "error": "the passkey operation has not ended yet: ask passkey_status again"}),
                        );
                    }
                }
            }
            let status = slot.state.lock().unwrap().status.clone();
            done(status)
        }
        _ => Called::Failed("no such tool".into()),
    }
}

/// What the vault lists for `token` on `rp_id`: each passkey's id and user name, and whether it may register one.
async fn listed(app: &App, token: u64, rp_id: &str) -> Result<(Vec<Value>, bool), String> {
    let vault = app.passkeys.vault.as_ref().ok_or("no passkey vault")?;
    let said = vault.ask("list", &json!({"token": crate::tokens::id_text(token), "rp_id": rp_id})).await?;
    let credentials = said["credentials"].as_array().ok_or("the passkey vault's list has no `credentials`")?;
    let shown = credentials
        .iter()
        .take(MAX_LISTED)
        .filter_map(|credential| {
            let id = credential["id"].as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID)?;
            let user = credential["user_name"].as_str().map(|user| user.chars().take(MAX_NAME).collect::<String>());
            Some(json!({"id": id, "user_name": user}))
        })
        .collect();
    if credentials.len() > MAX_LISTED {
        tracing::warn!(listed = credentials.len(), "the passkey vault listed more passkeys than are shown");
    }
    Ok((shown, said["register"] == true))
}

/// A passkey as the vault keeps it, checked.
struct Record {
    rp_id: String,
    credential_id: Vec<u8>,
    user_handle: Vec<u8>,
    /// Overwritten when it goes, however the record is dropped.
    private_key: zeroize::Zeroizing<Vec<u8>>,
    sign_count: i64,
    backup_eligible: bool,
    backup_state: bool,
    user_name: Option<String>,
    user_display_name: Option<String>,
}

/// Whether `der` is a P-256 private key in PKCS#8, the only kind a passkey goes in with (ES256).
fn p256(der: &[u8]) -> bool {
    use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, der, &ring::rand::SystemRandom::new()).is_ok()
}

impl Record {
    /// The record a vault's `get` answered, for `rp_id`: unpadded base64url bytes, a P-256 PKCS#8 key.
    fn from_vault(record: &Value, rp_id: &str) -> Result<Record, String> {
        let bytes = |name: &str, most: usize| -> Result<Vec<u8>, String> {
            let text = record[name].as_str().ok_or(format!("the vault's record has no `{name}`"))?;
            let bytes = URL_SAFE_NO_PAD
                .decode(text.trim_end_matches('='))
                .map_err(|_| format!("the vault's record's `{name}` is not base64url"))?;
            if bytes.is_empty() || bytes.len() > most {
                return Err(format!("the vault's record's `{name}` is empty or too long"));
            }
            Ok(bytes)
        };
        if record["rp_id"].as_str() != Some(rp_id) {
            return Err("the vault's record is of another relying party".into());
        }
        // Under its guard from the moment it is decoded: a key refused here, or a record refused below, is overwritten.
        let private_key = {
            let text = record["private_key"].as_str().ok_or("the vault's record has no `private_key`")?;
            let mut decoded = zeroize::Zeroizing::new(Vec::new());
            URL_SAFE_NO_PAD
                .decode_vec(text.trim_end_matches('='), &mut decoded)
                .map_err(|_| "the vault's record's `private_key` is not base64url")?;
            if decoded.is_empty() || decoded.len() > 1024 {
                return Err("the vault's record's `private_key` is empty or too long".into());
            }
            decoded
        };
        let record = Record {
            rp_id: rp_id.to_owned(),
            credential_id: bytes("credential_id", 1023)?,
            user_handle: bytes("user_handle", 64)?,
            private_key,
            sign_count: record["sign_count"].as_i64().unwrap_or(0),
            backup_eligible: record["backup_eligible"].as_bool().unwrap_or(true),
            backup_state: record["backup_state"].as_bool().unwrap_or(false),
            user_name: record["user_name"].as_str().map(|name| name.chars().take(MAX_NAME).collect()),
            user_display_name: record["user_display_name"].as_str().map(|name| name.chars().take(MAX_NAME).collect()),
        };
        if !p256(&record.private_key) {
            return Err("the vault's passkey is not a P-256 (ES256) private key in PKCS#8".into());
        }
        if !(-1..=i64::from(u32::MAX)).contains(&record.sign_count) {
            return Err("the vault's record's `sign_count` is out of range".into());
        }
        Ok(record)
    }

    /// The passkey a registration made, as the launcher said it (Chromium's credential, base64 bytes), for `rp_id`.
    fn from_browser(credential: &Value, rp_id: &str) -> Result<Record, String> {
        let bytes = |name: &str| {
            credential[name].as_str().and_then(|text| STANDARD.decode(text).ok()).filter(|bytes| !bytes.is_empty())
        };
        if credential["rpId"].as_str() != Some(rp_id) || credential["isResidentCredential"] != true {
            return Err("the site's passkey is not one of its own that a page finds by itself".into());
        }
        let private_key = bytes("privateKey").map(zeroize::Zeroizing::new);
        let (Some(credential_id), Some(user_handle), Some(private_key)) =
            (bytes("credentialId"), bytes("userHandle"), private_key)
        else {
            return Err("the site's passkey lacks its id, its user or its key".into());
        };
        let record = Record {
            rp_id: rp_id.to_owned(),
            credential_id,
            user_handle,
            private_key,
            sign_count: credential["signCount"].as_i64().unwrap_or(0),
            backup_eligible: credential["backupEligibility"].as_bool().unwrap_or(true),
            backup_state: credential["backupState"].as_bool().unwrap_or(false),
            user_name: credential["userName"].as_str().filter(|name| !name.is_empty()).map(str::to_owned),
            user_display_name: credential["userDisplayName"]
                .as_str()
                .filter(|name| !name.is_empty())
                .map(str::to_owned),
        };
        if !p256(&record.private_key) {
            return Err(
                "the site made a passkey of a kind other than ES256 (P-256), which the vault does not take".into()
            );
        }
        Ok(record)
    }

    /// As the vault takes it.
    fn for_vault(&self) -> Value {
        json!({
            "rp_id": self.rp_id,
            "credential_id": URL_SAFE_NO_PAD.encode(&self.credential_id),
            "user_handle": URL_SAFE_NO_PAD.encode(&self.user_handle),
            "private_key": URL_SAFE_NO_PAD.encode(&self.private_key),
            "sign_count": self.sign_count,
            "backup_eligible": self.backup_eligible,
            "backup_state": self.backup_state,
            "user_name": self.user_name,
            "user_display_name": self.user_display_name,
        })
    }

    /// As `WebAuthn.addCredential` takes it, with the counter it goes in with (-1 for none).
    fn for_browser(&self, sign_count: i64) -> Value {
        json!({
            "credentialId": STANDARD.encode(&self.credential_id),
            "isResidentCredential": true,
            "rpId": self.rp_id,
            "privateKey": STANDARD.encode(&self.private_key),
            "userHandle": STANDARD.encode(&self.user_handle),
            "signCount": sign_count,
            "backupEligibility": self.backup_eligible,
            "backupState": self.backup_state,
            "userName": self.user_name.clone().unwrap_or_default(),
            "userDisplayName": self.user_display_name.clone().unwrap_or_default(),
        })
    }

    /// The key its counter is kept under.
    fn key(&self) -> String {
        format!("{}/{}", self.rp_id, URL_SAFE_NO_PAD.encode(&self.credential_id))
    }
}

/// Takes the counter a counted passkey goes in with: past its record's, the highest given, and the clock's floor,
/// with [`RESERVE`] counters reserved on disk first. None when it is in use in another session, its counters ran out,
/// or the reservation could not be written.
fn count_from(passkeys: &Arc<Passkeys>, record: &Record) -> Result<Counted, String> {
    let key = record.key();
    if !passkeys.in_use.lock().unwrap().insert(key.clone()) {
        return Err(
            "this passkey is in another session's page now: one counted passkey goes in one page at a time".into()
        );
    }
    let mut counted = Counted { passkeys: passkeys.clone(), key, seed: 0, settled: None };
    let now = crate::timeline::now_ms() / 1000;
    let mut counters = passkeys.counters.lock().unwrap();
    let given = counters.given.get(&counted.key).copied().unwrap_or(0);
    let seed = given.max(u64::try_from(record.sign_count).unwrap_or(0)).max(floor(now));
    if seed + RESERVE > u64::from(u32::MAX) {
        return Err("this passkey's counter has run out: register a new one".into());
    }
    if !counters.keep(&counted.key, seed + RESERVE) {
        return Err("this passkey's counter could not be reserved on disk: try again".into());
    }
    counted.seed = seed;
    Ok(counted)
}

/// `arm_passkey`: reserves the session's operation, takes the passkey from the vault (or checks a registration is
/// allowed), and runs the operation as its own task, answering once the passkey is in, or why it is not.
async fn arm(app: &App, who: Owner, session: &Session, arguments: &Value) -> Called {
    let token = match eligible(app, who, session) {
        Ok(token) => token,
        Err(called) => return called,
    };
    let rp_id = match rp_id_of(arguments) {
        Ok(rp_id) => rp_id,
        Err(called) => return called,
    };
    let register = arguments["register"] == true;
    let id = arguments["id"].as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID).map(str::to_owned);
    if register == id.is_some() {
        return Called::Failed(format!("{ARM} takes {{rp_id, id}} to sign in, or {{rp_id, register: true}}"));
    }
    let Some(ended_by_agent) = session.agent.reserve_passkey(token) else {
        return match (session.agent.is_blocked(), session.agent.passkey.unconfirmed()) {
            (true, _) => Called::Controlled,
            (false, true) => Called::Failed(
                "an earlier passkey was never confirmed out of this session's browser: stop the session".into(),
            ),
            (false, false) => Called::Failed(
                "a passkey operation, or another call, runs on this session: wait for it (end_passkey ends a \
                     passkey)"
                    .into(),
            ),
        };
    };
    let slot = &session.agent.passkey;
    // Ended, nothing put in, however this call ends before the operation has it (its caller gone included).
    let mut reserved = Reserved { slot, handed: false };
    // A chat beside the session could use the token's passkey: none may run. Asked under the chat's lock after the
    // reservation, as a chat that starts asks under it whether one is reserved.
    if session.chat.lock().unwrap().is_some() {
        return Called::Failed("this session has a chat beside it, which could use the passkey: end it first".into());
    }
    let failed = |why: String| {
        slot.finish(json!({"state": "ended", "outcome": "failed", "error": why.clone()}), false);
        Called::Failed(why)
    };
    let vault = app.passkeys.vault.as_ref().expect("checked by eligible");
    let token_text = crate::tokens::id_text(token);
    // A person taking control meanwhile is not kept waiting for the vault: the operation ends there, nothing put in.
    let stopped = session.agent.stopped();
    // Nor is the agent's own end_passkey.
    let mut ending = ended_by_agent.clone();
    // What goes to the launcher, and the counter taken for it.
    let (request, counted) = if register {
        let listing = tokio::select! {
            biased;
            () = stopped.wait() => return Called::Controlled,
            _ = ending.wait_for(|ended| *ended) => return Called::Failed(refused_because("stopped")),
            listing = listed(app, token, &rp_id) => listing,
        };
        match listing {
            Ok((_, true)) => (json!({"mode": "register", "rp_id": rp_id}), None),
            Ok((_, false)) => {
                reserved.handed = true;
                return failed("the passkey vault does not let this token register a passkey for this site".into());
            }
            Err(why) => {
                reserved.handed = true;
                return failed(why);
            }
        }
    } else {
        let asked = json!({"token": token_text, "rp_id": rp_id, "id": id});
        let got = tokio::select! {
            biased;
            () = stopped.wait() => return Called::Controlled,
            _ = ending.wait_for(|ended| *ended) => return Called::Failed(refused_because("stopped")),
            got = vault.ask("get", &asked) => got,
        };
        let record = match got.and_then(|mut said| {
            let record = Record::from_vault(&said["record"], &rp_id);
            said.zeroize_strings();
            record
        }) {
            Ok(record) => record,
            Err(why) => {
                reserved.handed = true;
                return failed(why);
            }
        };
        if record.sign_count <= 0 {
            (json!({"mode": "sign_in", "rp_id": rp_id, "credential": record.for_browser(-1)}), None)
        } else {
            match count_from(&app.passkeys, &record) {
                Ok(counted) => {
                    let seed = counted.seed as i64;
                    let request = json!({
                        "mode": "sign_in", "rp_id": rp_id, "credential": record.for_browser(seed),
                        "ceiling": counted.seed + RESERVE,
                    });
                    (request, Some(counted))
                }
                Err(why) => {
                    reserved.handed = true;
                    return failed(why);
                }
            }
        }
    };
    let mut request = request;
    let text = request.to_string();
    request.zeroize_strings();
    if text.len() > display_protocol::frame::MAX_PASSKEY {
        reserved.handed = true;
        return failed("the vault's passkey is too large to put in a page".into());
    }
    // Asked again after the vault's answer: the token may have been revoked, or a person taken control, meanwhile.
    if let Err(called) = eligible(app, who, session) {
        return called;
    }
    let (armed_tx, armed_rx) = tokio::sync::oneshot::channel();
    let operation = Operation {
        passkeys: app.passkeys.clone(),
        slot: session.agent.passkey.clone(),
        stopped: Some(session.agent.stopped()),
        ended_by_agent,
        inspecting: session.inspecting.clone(),
        path: app.config.streams_dir.join(&session.id).join("display.sock"),
        token: token_text,
        rp_id: rp_id.clone(),
        register,
        request: Sealed(text),
        counted,
        armed: Some(armed_tx),
    };
    reserved.handed = true;
    tokio::spawn(operation.run());
    match armed_rx.await {
        Ok(Ok(origin)) => done(json!({
            "armed": true, "rp_id": rp_id, "mode": if register { "register" } else { "sign_in" }, "origin": origin,
            "expires_in_seconds": PASSKEY_LIFE.as_secs(),
            "next": "click the site's passkey button, read the page, then call end_passkey",
        })),
        Ok(Err(why)) => Called::Failed(why),
        Err(_) => Called::Failed("the passkey operation ended before it said whether the passkey went in".into()),
    }
}

/// One passkey operation, run as its own task: it holds the display link the passkey is in for, so a caller that
/// leaves never takes it out half way, and only its end frees the session's slot.
struct Operation {
    passkeys: Arc<Passkeys>,
    slot: Arc<Slot>,
    stopped: Option<crate::agent::Stopped>,
    /// What says the agent ended it (`end_passkey`).
    ended_by_agent: tokio::sync::watch::Receiver<bool>,
    inspecting: Arc<tokio::sync::Mutex<()>>,
    /// The session's display, where the passkey goes.
    path: PathBuf,
    token: String,
    rp_id: String,
    register: bool,
    request: Sealed,
    counted: Option<Counted>,
    armed: Option<tokio::sync::oneshot::Sender<Result<String, String>>>,
}

/// Why the launcher said a passkey did not go in, for the agent.
fn refused_because(error: &str) -> String {
    match error {
        "scope" => {
            "the page that shows is not the site's (https, on rp_id or below): go to its sign-in page first".into()
        }
        "no_page" => "no page shows: there is no page to put the passkey in".into(),
        "ambiguous" => "which page shows could not be told: click in the one to use, or try again".into(),
        "dialog" => "the page has a dialog open: close it first".into(),
        "devtools" => "this session runs with Developer tools, where no passkey goes in".into(),
        "unsupported" => "this session's browser image predates passkeys (a session on a newer one takes them)".into(),
        "busy" => "a passkey is still in this session's page, or coming out".into(),
        "stopped" => "it was ended before the passkey went in".into(),
        other => format!("the browser did not put the passkey in ({other})"),
    }
}

/// The origin of the page a passkey went into (`https://host[:port]`), none for an address that is not one.
fn origin(url: &str) -> Option<String> {
    let url = url::Url::parse(url).ok()?;
    let origin = url.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// When a passkey asked out must be out by, from now.
fn out_by() -> tokio::time::Instant {
    tokio::time::Instant::now() + PASSKEY_CLEANUP + Duration::from_secs(5)
}

impl Operation {
    async fn run(mut self) {
        let slot = self.slot.clone();
        let Some(stopped) = self.stopped.take() else { return };
        let mut ended_by_agent = self.ended_by_agent.clone();
        // One question of the page at a time while the page that shows is found (see `inspect`), released once the
        // passkey is in so the agent can click; waited for only until the operation is ended.
        let alone = tokio::select! {
            biased;
            () = stopped.wait() => None,
            _ = ended_by_agent.wait_for(|ended| *ended) => None,
            alone = self.inspecting.clone().lock_owned() => Some(alone),
        };
        let Some(alone) = alone else {
            return self.end(json!({"outcome": "stopped"}), false, Some(refused_because("stopped")));
        };
        let mut link = match DisplayLink::open(&self.path).await {
            Ok(link) => link,
            Err(why) => return self.end(json!({"outcome": "failed", "error": why}), false, Some(why)),
        };
        let request = std::mem::replace(&mut self.request, Sealed(String::new()));
        if let Err(why) = link.send(&Link::Passkey { request }).await {
            // Nothing says the display did not take it: the passkey may be in.
            return self.end(json!({"outcome": "failed", "error": why}), true, Some(why));
        }
        let mut alone = Some(alone);
        let mut armed: Option<Value> = None;
        let mut ended: Option<String> = None;
        let mut asked_out = false;
        // Whether its time ran out: what the browser calls stopped is then expired.
        let mut expired = false;
        let arm_by = tokio::time::Instant::now() + PASSKEY_ARM_WAIT + Duration::from_secs(5);
        let mut life_by = arm_by + PASSKEY_LIFE;
        let mut out: Option<tokio::time::Instant> = None;
        while ended.is_none() {
            let until = out.unwrap_or(if armed.is_some() { life_by } else { arm_by });
            let stop = tokio::select! {
                biased;
                () = stopped.wait(), if !asked_out => true,
                _ = ended_by_agent.wait_for(|ended| *ended), if !asked_out => true,
                () = tokio::time::sleep_until(until) => {
                    if asked_out { break }
                    expired = true;
                    true
                }
                read = link.read() => {
                    let Ok(links) = read else { break };
                    // Its first word and its last may come in one read: the whole read is taken before the agent
                    // is told whether the passkey went in.
                    for heard in links {
                        match heard {
                            Link::PasskeyArmed { answer } if armed.is_none() => {
                                armed = Some(serde_json::from_str(&answer).unwrap_or(json!({"armed": false})));
                            }
                            Link::PasskeyEnded { answer } => ended = Some(answer.0),
                            _ => {}
                        }
                    }
                    if let Some(said) = armed.as_ref().filter(|_| self.armed.is_some()) {
                        let reply = match (said["armed"] == true, ended.is_none() && !asked_out) {
                            // Its origin alone: the rest of an address may hold what a person typed.
                            (true, true) => Ok(origin(said["url"].as_str().unwrap_or_default())),
                            (true, false) => Err("the passkey came out before it could be used".to_owned()),
                            (false, _) => Err(refused_because(said["error"].as_str().unwrap_or("unknown"))),
                        };
                        if reply.is_ok() {
                            life_by = tokio::time::Instant::now() + PASSKEY_LIFE;
                            alone = None;
                            slot.set(json!({
                                "state": "armed", "rp_id": self.rp_id,
                                "mode": if self.register { "register" } else { "sign_in" },
                            }));
                        }
                        if let Some(answer) = self.armed.take() {
                            let _ = answer.send(reply.map(|origin| origin.unwrap_or_default()));
                        }
                    }
                    false
                }
            };
            if stop {
                asked_out = true;
                out = Some(out_by());
                if armed.as_ref().is_some_and(|said| said["armed"] == true) {
                    slot.set(json!({"state": "ending", "rp_id": self.rp_id}));
                }
                if link.send(&Link::PasskeyStop).await.is_err() {
                    break;
                }
            }
        }
        drop(alone);
        let Some(last) = ended else {
            let why = "the browser did not say the passkey is out".to_owned();
            return self.end(json!({"outcome": "unconfirmed", "error": why}), true, Some(why));
        };
        let mut last: Value = serde_json::from_str(&last).unwrap_or_default();
        let cleaned = last["cleanup"] == "done";
        let outcome = last["outcome"].as_str().unwrap_or("gone").to_owned();
        let count = last["count"].as_u64();
        let signed = last["asserted"] == true;
        let captured = last.get_mut("credential").map(Value::take);
        last.zeroize_strings();
        if let Some(counted) = self.counted.as_mut().filter(|_| cleaned) {
            counted.settled = Some(count.unwrap_or(counted.seed));
        }
        // The counter's range is settled, and the session may change hands, before the vault is asked anything. One
        // nothing says is out of the browser stays in use, its range reserved, for as long as the session lasts.
        match self.counted.take() {
            Some(counted) if !cleaned => slot.state.lock().unwrap().kept.push(counted),
            counted => drop(counted),
        }
        slot.released(!cleaned);
        let outcome = if expired && outcome == "stopped" { "expired".to_owned() } else { outcome };
        let mut status = json!({"outcome": outcome});
        // Whether the browser signed with it (Chromium may have asked silently first): the site says whether it
        // signed the agent in.
        if !self.register {
            status["signed"] = json!(signed);
        }
        let mut error = None;
        if let Some(mut credential) = captured {
            if cleaned {
                slot.set(json!({"state": "saving", "rp_id": self.rp_id}));
                match Record::from_browser(&credential, &self.rp_id) {
                    Ok(record) => {
                        let mut save = json!({"token": self.token, "record": record.for_vault()});
                        let vault = self.passkeys.vault.as_ref().expect("an operation runs with a vault");
                        // The vault's own words are not passed on: what it answers a request holding a key may quote it.
                        match vault.ask_quietly("save", &save).await {
                            Ok(said) => match said["id"].as_str().filter(|id| !id.is_empty() && id.len() <= MAX_ID) {
                                Some(id) => status["saved_id"] = json!(id),
                                None => error = Some("the passkey vault saved it without an id".to_owned()),
                            },
                            Err(why) => {
                                error = Some(format!("the browser made a passkey the vault did not save: {why}"))
                            }
                        }
                        save.zeroize_strings();
                    }
                    Err(why) => error = Some(why),
                }
            }
            credential.zeroize_strings();
        }
        if !cleaned {
            // A passkey the browser may still hold is not given to the vault, where another session could take it.
            let why = match self.register {
                true => {
                    "the browser did not confirm the passkey is out, so the vault was not given it (the site may hold it)"
                }
                false => "the browser did not confirm the passkey is out",
            };
            error.get_or_insert(why.to_owned());
        }
        if let Some(why) = &error {
            status["error"] = json!(why);
        }
        self.end(status, !cleaned, None);
    }

    /// Ends the operation: the session's slot says how (`status`, with `state` ended), `unconfirmed` when nothing says
    /// the passkey is out of the browser; a caller still waiting for whether it went in is told `refused`.
    fn end(mut self, mut status: Value, unconfirmed: bool, refused: Option<String>) {
        if let Some(armed) = self.armed.take() {
            let why = refused.unwrap_or_else(|| status["error"].as_str().unwrap_or("it did not go in").to_owned());
            let _ = armed.send(Err(why));
        }
        status["state"] = json!("ended");
        if status.get("rp_id").is_none() {
            status["rp_id"] = json!(self.rp_id);
        }
        // The counter's range is given back before the slot frees; one that may still be in the browser stays in use.
        match self.counted.take() {
            Some(counted) if unconfirmed => self.slot.state.lock().unwrap().kept.push(counted),
            counted => drop(counted),
        }
        self.slot.finish(status, unconfirmed);
    }
}

/// Overwrites every string in a JSON value before it is dropped: what held a passkey's key.
trait ZeroizeStrings {
    fn zeroize_strings(&mut self);
}

impl ZeroizeStrings for Value {
    fn zeroize_strings(&mut self) {
        match self {
            Value::String(text) => text.zeroize(),
            Value::Array(values) => values.iter_mut().for_each(ZeroizeStrings::zeroize_strings),
            Value::Object(fields) => fields.values_mut().for_each(ZeroizeStrings::zeroize_strings),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A P-256 key in PKCS#8, made for the test.
    fn key() -> Vec<u8> {
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
        let rng = ring::rand::SystemRandom::new();
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).unwrap().as_ref().to_vec()
    }

    fn vault_record(rp: &str, count: i64) -> Value {
        json!({"rp_id": rp, "credential_id": URL_SAFE_NO_PAD.encode(b"cred"), "user_handle": URL_SAFE_NO_PAD.encode(b"u1"),
               "private_key": URL_SAFE_NO_PAD.encode(key()), "sign_count": count, "backup_eligible": true,
               "backup_state": true, "user_name": "alice", "user_display_name": "Alice"})
    }

    #[test]
    fn a_vault_is_configured_by_an_https_url_and_its_bearer_or_not_at_all() {
        assert!(Vault::configured(None, None, None).unwrap().is_none());
        assert!(Vault::configured(None, Some("t"), None).is_err(), "a token without a vault");
        assert!(Vault::configured(Some("http://vault.test"), Some("t"), None).is_err());
        assert!(Vault::configured(Some("https://user:pw@vault.test"), Some("t"), None).is_err());
        assert!(Vault::configured(Some("https://vault.test"), None, None).is_err(), "a vault without its bearer");
        assert!(Vault::configured(Some("https://vault.test"), Some("two words"), None).is_err());
        assert!(Vault::configured(Some("https://vault.test/?tenant=a"), Some("t"), None).is_err(), "a query");
        let vault = Vault::configured(Some("https://vault.test/easi/"), Some("t0k"), Some("/ca.pem")).unwrap().unwrap();
        assert_eq!((vault.base.as_str(), vault.ca.as_deref()), ("https://vault.test/easi", Some(Path::new("/ca.pem"))));
    }

    #[test]
    fn a_vaults_record_is_taken_only_for_its_relying_party_with_a_p256_key_and_goes_in_as_chromium_takes_it() {
        let record = Record::from_vault(&vault_record("example.com", 0), "example.com").unwrap();
        let browser = record.for_browser(-1);
        assert_eq!(browser["credentialId"], STANDARD.encode(b"cred"));
        assert_eq!(browser["userHandle"], STANDARD.encode(b"u1"));
        assert_eq!((browser["signCount"].as_i64(), browser["isResidentCredential"].as_bool()), (Some(-1), Some(true)));
        assert_eq!(browser["rpId"], "example.com");
        assert!(Record::from_vault(&vault_record("other.com", 0), "example.com").is_err());
        let mut rsa = vault_record("example.com", 0);
        rsa["private_key"] = json!(URL_SAFE_NO_PAD.encode(b"not a key"));
        assert!(Record::from_vault(&rsa, "example.com").is_err());
        let mut far = vault_record("example.com", 0);
        far["sign_count"] = json!(u64::from(u32::MAX) + 1);
        assert!(Record::from_vault(&far, "example.com").is_err());
        let mut missing = vault_record("example.com", 0);
        missing.as_object_mut().unwrap().remove("user_handle");
        assert!(Record::from_vault(&missing, "example.com").is_err());
    }

    #[test]
    fn a_registered_passkey_goes_to_the_vault_as_base64url_and_only_as_its_relying_partys_own() {
        let key = key();
        let made = json!({"credentialId": STANDARD.encode(b"new"), "rpId": "example.com", "privateKey": STANDARD.encode(&key),
                          "userHandle": STANDARD.encode(b"u9"), "signCount": 1, "isResidentCredential": true,
                          "backupEligibility": true, "backupState": false, "userName": "bob", "userDisplayName": ""});
        let record = Record::from_browser(&made, "example.com").unwrap();
        let kept = record.for_vault();
        assert_eq!(kept["credential_id"], URL_SAFE_NO_PAD.encode(b"new"));
        assert_eq!(kept["private_key"], URL_SAFE_NO_PAD.encode(&key));
        assert_eq!((kept["sign_count"].as_i64(), kept["user_display_name"].is_null()), (Some(1), true));
        let mut other = made.clone();
        other["rpId"] = json!("evil.test");
        assert!(Record::from_browser(&other, "example.com").is_err());
        let mut server_side = made;
        server_side["isResidentCredential"] = json!(false);
        assert!(Record::from_browser(&server_side, "example.com").is_err());
    }

    #[test]
    fn a_counted_passkey_starts_past_its_record_what_was_given_and_the_clock_and_reserves_a_range_first() {
        let app = crate::app::test_app(false);
        let mut record = Record::from_vault(&vault_record("example.com", 5), "example.com").unwrap();
        let now = crate::timeline::now_ms() / 1000;
        let counted = count_from(&app.passkeys, &record).unwrap();
        assert!(counted.seed >= floor(now) && counted.seed >= 5);
        let seed = counted.seed;
        let on_disk = |app: &App| Counters::load(&app.config.state_dir).given.get(&record.key()).copied();
        assert_eq!(on_disk(&app), Some(seed + RESERVE), "reserved before it goes in");
        assert!(count_from(&app.passkeys, &record).is_err(), "in one page at a time");
        // Out, having signed twice: what was not used is given back.
        let mut counted = counted;
        counted.settled = Some(seed + 2);
        drop(counted);
        assert_eq!(on_disk(&app), Some(seed + 2));
        // Unconfirmed: the range stays reserved, and the next starts past it.
        let counted = count_from(&app.passkeys, &record).unwrap();
        assert!(counted.seed >= seed + 2);
        let unconfirmed = counted.seed;
        drop(counted);
        assert_eq!(on_disk(&app), Some(unconfirmed + RESERVE));
        assert!(count_from(&app.passkeys, &record).unwrap().seed >= unconfirmed + RESERVE);
        // A counter near its end is refused.
        record.sign_count = i64::from(u32::MAX) - 10;
        let mut far = record.credential_id.clone();
        far.push(1);
        record.credential_id = far;
        assert!(count_from(&app.passkeys, &record).is_err());
    }

    #[test]
    fn the_floor_grows_four_a_second_from_2026() {
        assert_eq!(floor(EPOCH - 5), 0);
        assert_eq!(floor(EPOCH + 10), 40);
        assert!(floor(EPOCH + 34 * 365 * 86_400) + RESERVE < u64::from(u32::MAX), "fits until 2060");
    }

    #[test]
    fn a_relying_party_is_a_domain() {
        for good in ["example.com", "Accounts.Example.com", " a-b.co.uk "] {
            assert!(rp_id_of(&json!({"rp_id": good})).is_ok(), "{good}");
        }
        for bad in ["", "localhost", ".example.com", "example.com.", "exa mple.com", "https://example.com", "例え.jp"]
        {
            assert!(rp_id_of(&json!({"rp_id": bad})).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_slot_holds_one_operation_and_settles_once_it_ends_confirmed() {
        let slot = Slot::default();
        let ended = slot.reserve(1).unwrap();
        assert!(slot.reserve(2).is_none(), "one at a time");
        assert!(slot.active());
        // Out of the browser: the session may change hands while the vault still saves.
        slot.released(false);
        assert!(!slot.active() && slot.reserve(2).is_none(), "still busy saving");
        slot.finish(json!({"state": "ended"}), false);
        assert!(!slot.unconfirmed());
        assert!(!*ended.borrow(), "its end was never asked");
        let _ended = slot.reserve(2).unwrap();
        slot.finish(json!({"state": "ended"}), true);
        assert!(slot.unconfirmed(), "for good: nothing said the passkey is out");
        assert!(slot.reserve(3).is_none(), "and no other passkey goes in");
    }

    #[tokio::test]
    async fn settling_waits_for_the_operation_to_end_within_its_bound() {
        let slot = Arc::new(Slot::default());
        assert!(slot.settle(Duration::from_millis(10)).await, "none runs");
        let _ended = slot.reserve(1);
        assert!(!slot.settle(Duration::from_millis(20)).await, "still running");
        let ending = slot.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            ending.finish(json!({}), false);
        });
        assert!(slot.settle(Duration::from_secs(5)).await);
    }
}
