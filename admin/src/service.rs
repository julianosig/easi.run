//! The session operations every way in shares: starting, describing and stopping a session, and one agent call with
//! its admission, takeover blocking and redaction. The HTTP handlers authenticate their caller and map these outcomes to
//! their own responses; none calls the agent directly.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use display_protocol::frame::Settings;
use display_protocol::session::{MAX_URL, start_url};
use egress::check::CheckOutcome;
use serde_json::{Value, json};

use crate::agent;
use crate::app::{self, App, Session};
use crate::coded::{Code, Coded};
use crate::controller::NewSession;
use crate::redact::Scrub;

/// How long a new session's display has to open its stream socket, and how often the admin looks for it.
const DISPLAY_START: Duration = Duration::from_secs(10);
const DISPLAY_POLL: Duration = Duration::from_millis(100);

/// Who made a call, as a timeline names them: `via` `token` (and the token's name), `local` (the local MCP clients) or
/// `admin` (the administrator's page).
pub fn caller(app: &App, who: app::Owner) -> Value {
    match who {
        app::Owner::Token(id) => json!({"via": "token", "token": app.tokens.lock().unwrap().name(id)}),
        app::Owner::Local => json!({"via": "local"}),
        app::Owner::Chat(id, _) => {
            json!({"via": "chat", "chat": app.chats_running.lock().unwrap().get(&id).map(|(_, name)| name.clone())})
        }
        app::Owner::Admin | app::Owner::Visitor(_) => json!({"via": "admin"}),
    }
}

/// `fields` with who made the call ([`caller`]) added.
pub fn by(mut fields: Value, caller: &Value) -> Value {
    if let (Value::Object(fields), Value::Object(caller)) = (&mut fields, caller) {
        fields.extend(caller.clone());
    }
    fields
}

/// What the session's page shows beyond its screen, as its viewers are told it (see `relay::keep_told`).
pub fn session_state(session: &Session) -> String {
    let help = session
        .state
        .lock()
        .unwrap()
        .help
        .as_ref()
        .map(|h| json!({"reason": h.reason, "message": h.message, "since": h.since}));
    let chat = session.chat.lock().unwrap().as_ref().map(crate::chat::Chat::shown);
    let asks = crate::agent_files::asks(session);
    json!({"help": help, "chat": chat, "asks": asks["asks"], "revision": session.agent.timeline.revision()}).to_string()
}

/// What the session's containers use, and how many viewers watch, as a viewer watching it is told.
pub async fn session_usage(app: &App, session: &Session) -> String {
    let containers = session.containers(&app.controller).await;
    let viewers = session.state.lock().unwrap().viewers.len();
    json!({"containers": containers, "viewers": viewers}).to_string()
}

pub fn describe(session: &Session) -> Value {
    let state = session.state.lock().unwrap();
    json!({
        "id": session.id,
        // The ids it had before the admin was stopped under it (see `resume`): a page that holds one finds it by them.
        "was": session.origin.was,
        "url": session.url,
        "devtools": session.devtools,
        // The agents the administrator let reach this run besides its owner (a saved session's are its own list).
        "agents": session.allowed.iter().filter_map(|who| match who {
            app::Owner::Token(id) => Some(crate::tokens::id_text(*id)),
            app::Owner::Local => Some("local".to_owned()),
            _ => None,
        }).collect::<Vec<_>>(),
        // Not once it is ending: its relay may be gone already, and its port another session's.
        "cdp_port": session.cdp_port.filter(|_| !*session.ended.borrow()),
        "egress": session.egress,
        "egress_id": session.egress_id,
        "profile": session.profile.as_ref().map(|p| json!({"id": p.id, "name": p.name})),
        "features": session.features,
        "viewers": state.viewers.len(),
        "lease_epoch": state.lease_epoch,
        "controlled": state.holder.is_some(),
        "agent_blocked": session.agent.is_blocked(),
        "redactions": state.redactions.len(),
        "redactions_full": state.redactions.saturated,
        "settings": *session.settings.borrow(),
        "idle_fps": session.origin.idle_fps,
        "network": state.network,
        "failed": state.failed,
        "chat": session.chat.lock().unwrap().as_ref().map(crate::chat::Chat::shown),
        "help": state.help.as_ref().map(|h| json!({"reason": h.reason, "message": h.message, "since": h.since})),
    })
}

/// Where the administrator watches a session: the admin page, which opens that session's viewer once they are logged
/// in.
pub fn watch_url(app: &App, id: &str) -> String {
    format!("{}#session={id}", page(&app.config.origin, &app.config.static_path))
}

/// The admin page's address: the origin and the web client's path (`ADMIN_STATIC_PATH`), with its slash.
fn page(origin: &str, static_path: &str) -> String {
    let page = if static_path == "/" { "/".to_owned() } else { format!("{static_path}/") };
    format!("{origin}{page}")
}

/// The sessions `who` may reach (see [`App::reachable`]).
pub fn sessions_of(app: &App, who: app::Owner) -> Vec<Arc<Session>> {
    app.sessions.lock().unwrap().values().filter(|s| app.reachable(who, s)).cloned().collect()
}

/// A start URL as a caller gave it, trimmed, and checked as the controller checks it again
/// ([`start_url`]).
pub fn target(url: &str) -> Result<String, Coded> {
    let url = url.trim();
    start_url(url).map_err(|why| Coded::new(Code::BadUrl, format!("the URL {why}")).with("max", MAX_URL))?;
    Ok(url.to_owned())
}

/// The egress a start asks for: by its id (the administrator's page) or by its name (agents).
pub enum EgressChoice {
    Id(String),
    Name(String),
}

/// What a new session is started with.
pub struct Start {
    /// The new session's id (see [`session_id`]).
    pub id: String,
    pub url: String,
    pub devtools: bool,
    /// Its Chrome's DevTools on the server's loopback, for Playwright, Puppeteer or Selenium: the administrator's choice
    /// alone, never an agent's or the demo's, and DevTools mode with it.
    pub cdp: bool,
    pub egress: Option<EgressChoice>,
    pub kiosk: bool,
    pub lane: Option<u8>,
    pub owner: app::Owner,
    /// That the owner started it for its agent, whoever the owner is (see `Session::started_by_agent`).
    pub agent: bool,
    pub features: app::Features,
    /// The id of a saved profile to start from, which `owner` must be allowed to use (see `profiles`).
    pub profile: Option<String>,
    /// Its screen's size, as the window that will watch it asks (within what the protocol carries); the configured
    /// size if none.
    pub size: Option<(u32, u32)>,
    /// Its browser's languages, in place of the installation's (or its egress's): a demo visitor's own.
    pub languages: Option<Vec<String>>,
    /// The frames a second it is started with; the defaults for what is left out (see [`Fps`]).
    pub fps: Fps,
    /// What it brings with it, when it is a session the admin starts again after it was stopped itself (see `resume`).
    pub resumed: Option<crate::resume::Resumed>,
    /// The agents (tokens, the local MCP clients) the administrator let reach it besides its owner, for this run alone
    /// (see `App::reachable`).
    pub allowed: Vec<app::Owner>,
}

/// The frames a second a session is started with. Its screen refreshes at `idle` while nobody watches, and its browser
/// draws no faster: an agent works at that rate, at a fraction of the processor. While someone watches, or a recording
/// is made, the screen follows what they take, up to the installation's maximum; `max` is the most a viewer is sent
/// at first (its `settings.max_fps`, which may change while it runs).
///
/// A session with CDP is started with the installation's maximums where its start names no rate: what drives it there
/// (Playwright, say) waits on the page's frames before a click and the like, nobody need be watching, and the display
/// cannot tell that someone works. Thirty clicks took 1.1 s at 60 frames a second, 2.1 s at 30 and 11.9 s at 5.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Fps {
    pub idle: Option<u32>,
    pub max: Option<u32>,
}

impl Fps {
    /// Both rates, with the defaults for what was left out: each from the least the installation takes to its
    /// maximum (`cap`), and `idle` no more than `max` nor than the installation's idle maximum (`idle_cap`).
    pub fn within(self, cap: u8, idle_cap: u8) -> Result<(u8, u8), Coded> {
        self.started(false, cap, idle_cap)
    }

    /// The same for a session's start, whose defaults are the maximums themselves when it has CDP (`cdp`).
    pub fn started(self, cdp: bool, cap: u8, idle_cap: u8) -> Result<(u8, u8), Coded> {
        let (idle_default, watch_default) = if cdp { (u8::MAX, u8::MAX) } else { (app::IDLE_FPS, app::WATCH_FPS) };
        let least = *app::FPS_LIMITS.start();
        // Any number asked for is answered here: one no rate could be is outside the range like any other.
        let asked = |rate: Option<u32>, otherwise: u8| rate.map_or(Some(otherwise), |rate| u8::try_from(rate).ok());
        let max = asked(self.max, watch_default.min(cap)).filter(|max| (least..=cap).contains(max));
        let idle = max.and_then(|max| {
            let most = max.min(idle_cap);
            asked(self.idle, idle_default.min(most)).filter(|idle| (least..=most).contains(idle))
        });
        idle.zip(max).ok_or_else(|| {
            let held = if idle_cap < cap { format!(", {idle_cap} at the most") } else { String::new() };
            let why = format!(
                "max_fps goes from {least} to {cap}, this installation's maximum, and idle_fps from {least} to max_fps{held}"
            );
            Coded::new(Code::BadRequest, why)
        })
    }

    /// The rates a session had, within what this installation takes now: its maximums may have changed since.
    pub fn kept(idle: u8, max: u8, cap: u8, idle_cap: u8) -> Fps {
        let least = *app::FPS_LIMITS.start();
        let max = (max != 0).then(|| max.clamp(least, cap));
        let idle = (idle != 0).then(|| idle.clamp(least, max.unwrap_or(cap).min(idle_cap)));
        Fps { idle: idle.map(u32::from), max: max.map(u32::from) }
    }
}

/// Why a start was refused or failed: its status, and what it says (see `coded`): a failed check of its egress, by
/// the check's code, with its `detail`.
#[derive(Clone, Debug)]
pub struct Refused {
    pub status: StatusCode,
    pub why: Coded,
}

impl From<(StatusCode, Coded)> for Refused {
    fn from((status, why): (StatusCode, Coded)) -> Refused {
        Refused { status, why }
    }
}

impl Refused {
    /// As JSON: `{"code", "error", ...fields}`.
    pub fn response(self) -> Response {
        crate::api::coded(self.status, self.why)
    }
}

/// A new session id, of six random bytes.
pub fn session_id() -> String {
    display_protocol::session::SessionId::from_bytes(rand::random()).to_string()
}

/// Starts a session and lists it once its display is up, and its saved profile, if it starts from one, is restored; a
/// session that fails to start, or whose display never comes up, is undone.
pub async fn start(app: &Arc<App>, start: Start) -> Result<Arc<Session>, Refused> {
    let Start {
        id,
        url,
        devtools,
        cdp,
        egress,
        kiosk,
        lane,
        owner,
        agent: for_agent,
        features,
        profile,
        size,
        languages,
        fps,
        resumed,
        allowed,
    } = start;
    let (idle_fps, watch_fps) =
        fps.started(cdp, app.config.max_fps, app.config.max_idle_fps).map_err(|why| (StatusCode::BAD_REQUEST, why))?;
    if cdp && (owner != app::Owner::Admin || app.config.demo.is_some()) {
        let why = "CDP is the administrator's choice alone, and never the demo's";
        return Err((StatusCode::FORBIDDEN, Coded::new(Code::Forbidden, why)).into());
    }
    // An agent's own session runs in DevTools mode only when the administrator let its token start one (see
    // `Tokens::may_devtools`); the local MCP clients never may. One the admin starts again after it stopped (see
    // `resume`) is that session going on, which keeps its mode as a running one does when the permission is taken back.
    let may_devtools = resumed.is_some()
        || match owner {
            app::Owner::Token(id) => app.tokens.lock().unwrap().may_devtools(id),
            app::Owner::Local => false,
            _ => true,
        };
    if devtools && !may_devtools {
        let why = "the administrator has not let this agent start sessions with DevTools; ask them to allow it for \
                   its token, or to start the session and let the agent reach it";
        return Err((StatusCode::FORBIDDEN, Coded::new(Code::Forbidden, why)).into());
    }
    // Whoever it starts for must still be allowed to act: a session that starts again has no request of theirs behind
    // it, and nothing of it is made for a token revoked since.
    if !app.may_act(owner) {
        return Err((StatusCode::UNAUTHORIZED, Coded::new(Code::TokenRevoked, "the token was revoked")).into());
    }
    let devtools = devtools || cdp;
    let Some(reservation) = app::reserve(app) else {
        if app.stopping.load(std::sync::atomic::Ordering::SeqCst) {
            let why = "the admin is stopping (an update or a restart); try again once it is back";
            return Err((StatusCode::SERVICE_UNAVAILABLE, Coded::new(Code::AdminStopping, why)).into());
        }
        return Err(
            (StatusCode::CONFLICT, Coded::new(Code::TooManySessions, "too many sessions; stop one first")).into()
        );
    };
    // Taken for this session now, so no other starts from it meanwhile; given back on every way out before the session
    // is listed, and by its stop after.
    let profile = profile.map(|profile| {
        let kek = app.auth.lock().unwrap().kek();
        app.profiles.lock().unwrap().reserve(owner, &profile, &id, kek.as_ref())
    });
    let profile = profile.transpose().map_err(|refused| {
        // An agent cannot go on until the administrator logs in: they are told (see `notify`).
        if refused == crate::profiles::Refused::Locked && owner != app::Owner::Admin {
            app.notify.send(crate::notify::Event::UnlockNeeded, None);
        }
        refused.answer()
    })?;
    // Taken for this session as it is now, so it cannot be deleted meanwhile; given back as the profile is.
    let egress = egress.map(|choice| {
        let (key, by_name) = match &choice {
            EgressChoice::Id(id) => (id, false),
            EgressChoice::Name(name) => (name, true),
        };
        app.egresses.lock().unwrap().reserve(key, by_name, &id)
    });
    let egress = match egress.transpose() {
        Ok(egress) => egress,
        Err(_) => {
            if let Some(profile) = &profile {
                app.profiles.lock().unwrap().release(&profile.id, &id);
            }
            return Err((StatusCode::BAD_REQUEST, Coded::new(Code::NoProxy, "no such egress")).into());
        }
    };
    let release = || {
        if let Some(profile) = &profile {
            app.profiles.lock().unwrap().release(&profile.id, &id);
        }
        app.egresses.lock().unwrap().release(&id);
    };
    // Through an egress, the upstream's user name carries the session's id for providers that keep one exit address per
    // such session; that very upstream is checked before anything of the session exists, unless it is the same for
    // every session and passed a check just now.
    // A saved session's own id stands for it there across its resumes, so such a provider keeps it at the same address;
    // a session that starts again after the admin was stopped keeps the one it first had.
    let first = resumed.as_ref().map(|r| r.route.as_str()).filter(|route| !route.is_empty());
    let route = profile.as_ref().map_or(first.unwrap_or(&id), |p| p.id.as_str()).to_owned();
    let upstream = match egress.as_ref().map(|e| e.upstream.for_session(&route)).transpose() {
        Ok(upstream) => upstream,
        Err(why) => {
            release();
            let why = Coded::new(Code::ServerFailed, format!("the egress: {why}"));
            return Err((StatusCode::INTERNAL_SERVER_ERROR, why).into());
        }
    };
    if let (Some(egress), Some(upstream)) = (&egress, &upstream)
        && !app.egresses.lock().unwrap().passed(egress)
    {
        let began = Instant::now();
        let checked = crate::egresses::check(&app.controller, upstream).await;
        let refused = match &checked {
            Ok(checked) => {
                app.egresses.lock().unwrap().record(egress, began, checked);
                match checked {
                    CheckOutcome::Passed { .. } => None,
                    CheckOutcome::Failed { reason, detail } => Some(Refused {
                        status: StatusCode::FAILED_DEPENDENCY,
                        why: Coded::new(
                            Code::of_check(*reason),
                            format!("the egress {} failed its check: {detail}", egress.name),
                        )
                        .with("detail", detail.clone())
                        .with("name", egress.name.clone()),
                    }),
                }
            }
            Err(unchecked) => Some(unchecked.answer().into()),
        };
        if let Some(refused) = refused {
            release();
            tracing::info!(session = %id, "a start was refused: its egress did not pass its check");
            return Err(refused);
        }
    }
    let dir = app.config.streams_dir.join(&id);
    if let Err(e) = std::fs::create_dir(&dir) {
        release();
        return Err((StatusCode::INTERNAL_SERVER_ERROR, Coded::new(Code::ServerFailed, e.to_string())).into());
    }
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o770));
    let size = size.unwrap_or((app.config.width, app.config.height));
    // Through an egress, the browser says it is where that egress leaves; it speaks the languages given, if any.
    let mut locale = egress.as_ref().map_or(&app.config.locale, |e| &e.locale).clone();
    if let Some(languages) = &languages {
        locale.languages.clone_from(languages);
    }
    // Its browser's profile as the admin kept it, when it starts again and holds no saved session.
    let kept = resumed.as_ref().and_then(|r| r.kept.as_ref());
    let walled = app.config.demo.is_some();
    let new = NewSession {
        session: &id,
        url: &url,
        devtools,
        size,
        idle_fps,
        // Its screen may go as fast as the installation allows: what its viewers take may be raised while it runs.
        max_fps: app.config.max_fps,
        locale: &locale,
        lane,
        egress: upstream.as_ref(),
        kiosk,
        walled,
        profile: profile.is_some() || kept.is_some(),
        cdp,
    };
    let mut cdp_port = None;
    let failed = match app.controller.create_session(&new).await {
        // The controller may still hold what it built: a rollback it could not complete, or a build it finishes after
        // this gave up waiting. It is stopped like any failed session.
        Err(e) => Some(Coded::new(Code::ServerFailed, e)),
        Ok(port) => {
            cdp_port = port;
            let socket = dir.join("display.sock");
            let deadline = Instant::now() + DISPLAY_START;
            let mut ready = socket.exists();
            while !ready && Instant::now() < deadline {
                tokio::time::sleep(DISPLAY_POLL).await;
                ready = socket.exists();
            }
            // A display that never opened its stream socket cannot be watched.
            if !ready {
                tracing::warn!(session = %id, timeout = ?DISPLAY_START, "the display did not open its stream socket");
                Some(Coded::new(Code::DisplayNotStarted, "the display did not start"))
            } else if let Some(profile) = &profile {
                // Chrome starts once its profile is in place.
                crate::profiles::restore(app, &id, profile).await.err().inspect(|why| {
                    // Escaped: the browser's part of it may name a file a page chose.
                    tracing::warn!(session = %id, ?why, "the session's profile was not restored");
                })
            } else if let Some((kept, archive)) = kept {
                crate::profiles::restore_from(app, &id, kept, archive).await.err().inspect(|why| {
                    tracing::warn!(session = %id, ?why, "what was kept of the session's browser was not restored");
                })
            } else {
                None
            }
        }
    };
    let name = egress.as_ref().map(|e| e.name.clone());
    let agent = agent::Agent::new(id.clone(), app.controller.clone(), dir.join("display.sock"));
    let mut session = Session::new(id.clone(), url, devtools, name, owner, features, agent);
    session.allowed = allowed;
    // An agent's start (through the agent API or MCP) gives it control: a person who opens it watches until they take
    // over (see `Session::admit`).
    if for_agent {
        session.started_by_agent();
    }
    session.profile = profile;
    session.cdp_port = cdp_port;
    session.egress_id = egress.map(|e| e.id);
    let again = resumed.is_some();
    let (was, redactions) = resumed.map(|r| (r.was, r.redactions)).unzip();
    session.origin =
        app::Origin { cdp, kiosk, lane, size, idle_fps, languages, for_agent, route, was: was.unwrap_or_default() };
    session.settings.send_replace(Settings { max_fps: watch_fps, ..Settings::default() });
    // Before anyone can reach it: what a person typed in it stays hidden from its agent, as before the admin stopped,
    // and the agent's next result says its pages were loaded again.
    if let Some(redactions) = redactions {
        let state = session.state.get_mut().unwrap();
        state.redactions = crate::redact::Redactions::of(redactions);
        state.resumed = true;
    }
    // Its archive: its timeline, and its agent's screen unless the session says not to (never in the demo).
    if app.config.demo.is_none() {
        let (store, for_it, recorded) = (app.replays.clone(), id.clone(), session.features.replay);
        match tokio::task::spawn_blocking(move || store.create(&for_it, recorded)).await {
            Ok(Ok(recording)) => session.recording = Some(recording),
            Ok(Err(e)) => tracing::warn!(session = %id, %e, "the session's archive cannot be kept"),
            Err(e) => tracing::warn!(session = %id, %e, "the session's archive cannot be kept"),
        }
    }
    let session = Arc::new(session);
    // Its place passes to the listing under the sessions lock, so it is never counted twice. Listed only if its owner
    // may still act: a token revoked while this started never gets it. The check and the listing happen under the
    // sessions lock, which the revocation's search for the token's sessions takes after it marked the token revoked,
    // so one of them always finds the session.
    // A session that starts again is listed only while the admin is not stopping, which is set under the same lock: it
    // is then either kept again by that stop, under its new id, or undone here, and what was kept of it stays.
    // Likewise a token's DevTools mode, which the administrator may have stopped allowing while it started.
    let (allowed, stopped, devtools_withdrawn) = {
        let mut sessions = app.sessions.lock().unwrap();
        sessions.insert(id.clone(), session.clone());
        drop(reservation);
        let withdrawn = session.devtools
            && !again
            && matches!(owner, app::Owner::Token(token) if !app.tokens.lock().unwrap().may_devtools(token));
        // Failed before anyone can reach it: no call is admitted on its way out.
        if withdrawn {
            let why = "the administrator stopped letting this token start sessions with DevTools as it started";
            session.state.lock().unwrap().failed = Some(Coded::new(Code::Forbidden, why));
        }
        (app.may_act(owner), again && app.stopping.load(std::sync::atomic::Ordering::SeqCst), withdrawn)
    };
    let failed = failed.or_else(|| {
        let why = "the admin is stopping (an update or a restart); try again once it is back";
        stopped.then(|| Coded::new(Code::AdminStopping, why))
    });
    if let Some(why) = failed {
        // Undone rather than kept. If the undo fails, the session stays listed as failed, so stopping it can be
        // retried.
        session.state.lock().unwrap().failed = Some(why.clone());
        app::list_changed();
        return Err(match stop(app, &session).await {
            Ok(()) => (StatusCode::BAD_GATEWAY, why),
            Err(e) => {
                let told = format!("{why}, and stopping it failed: {e}");
                (StatusCode::BAD_GATEWAY, why.told(told))
            }
        }
        .into());
    }
    if !allowed {
        tracing::info!(session = %id, "its token was revoked while it started; stopping it");
        session.state.lock().unwrap().failed = Some(Coded::new(Code::TokenRevoked, "its token was revoked"));
        let _ = stop(app, &session).await;
        return Err((StatusCode::UNAUTHORIZED, Coded::new(Code::TokenRevoked, "the token was revoked")).into());
    }
    if devtools_withdrawn {
        let why = "the administrator stopped letting this token start sessions with DevTools as it started";
        tracing::info!(session = %id, "{why}; stopping it");
        let _ = stop(app, &session).await;
        return Err((StatusCode::FORBIDDEN, Coded::new(Code::Forbidden, why)).into());
    }
    // A saved session remembers where it left from, so a resume that names no egress leaves from there again.
    if let Some(profile) = &session.profile {
        app.profiles.lock().unwrap().left_through(&profile.id, session.egress_id.as_deref());
    }
    if app.config.demo.is_none() {
        crate::agent_files::spawn(app.clone(), session.clone());
    }
    if let Some(recording) = session.recording.as_ref().filter(|r| r.recorded) {
        crate::replay::spawn(app.clone(), session.clone(), recording.clone());
    }
    // From its start, so what opens it after a crash finds what it says of itself.
    keep_archive(app, &session, None).await;
    let by = if matches!(session.owner, app::Owner::Admin) { "person" } else { "agent" };
    if app.config.demo.is_some() {
        session.agent.timeline.off();
    }
    session.agent.timeline.push("session", json!({"state": if again { "resumed" } else { "started" }, "by": by}));
    tracing::info!(session = %id, devtools, again, "session started");
    app::list_changed();
    Ok(session)
}

pub async fn stop(app: &App, session: &Session) -> Result<(), String> {
    end(app, session, false).await
}

/// Stops `session`; with `keep`, as the admin itself is stopped, what starts it again is kept first (see `resume`).
async fn end(app: &App, session: &Session, keep: bool) -> Result<(), String> {
    {
        let mut state = session.state.lock().unwrap();
        // Ended under the state lock, before the revocation: no grant comes after it (see `Session::admit`). A relay
        // that cannot take the close (blocked on a viewer that stopped reading) ends anyway.
        session.ended.send_replace(true);
        Session::set_holder(&mut state, None);
        for viewer in state.viewers.values() {
            let _ = viewer.tx.try_send(app::ToViewer::Close("the session ended"));
        }
    }
    // One end at a time: a second stop waits for the first, whose save needs the browser, and finds the session gone.
    let _ending = session.ending.lock().await;
    // A stop someone asked for: whatever the admin's own stop kept of it meanwhile, it starts no more.
    if !keep {
        app.resumes.cancel(&session.id);
    }
    if app.session(&session.id).is_none() {
        return Ok(());
    }
    let keep = keep && app.config.demo.is_none();
    // A call under way ends first, or its agent is stopped: nothing acts on the page while its profile is saved.
    let quiet = if session.profile.is_some() || keep {
        session.agent.quiesce_for_good().await.map(drop)
    } else {
        // Nor does a passkey's operation lose what a site registered: it ends, and its save is waited for.
        session.agent.end_passkey().await;
        Ok(())
    };
    // Its agent link gives its controller connection back first, so the stop itself finds one free.
    session.agent.detach();
    // Its profile is saved while its browser still runs; a profile that was never restored is not.
    let mut saved = None;
    if let Some(profile) = &session.profile {
        match &quiet {
            Ok(()) => saved = Some(crate::profiles::save_at_end(app, &session.id, profile).await),
            Err(why) => crate::profiles::not_saved_at_end(app, &session.id, profile, why).await,
        }
    }
    if keep {
        crate::resume::keep(app, session, quiet.is_ok(), saved).await;
    }
    // A session the controller did not stop stays listed, marked failed, so stopping it can be retried.
    if let Err(e) = app.controller.stop_session(&session.id).await {
        session.state.lock().unwrap().failed = Some(Coded::new(Code::StopFailed, format!("stopping failed: {e}")));
        app::list_changed();
        return Err(e);
    }
    app.sessions.lock().unwrap().remove(&session.id);
    app::list_changed();
    keep_timeline(app, session).await;
    if let Some(profile) = &session.profile {
        app.profiles.lock().unwrap().release(&profile.id, &session.id);
    }
    app.egresses.lock().unwrap().release(&session.id);
    let _ = std::fs::remove_dir_all(app.config.streams_dir.join(&session.id));
    let _changing = app.chat_changes.lock().await;
    crate::chat::forget(app, session);
    // Again: the stopped run and the saved session it held are what the lists read now.
    app::list_changed();
    Ok(())
}

/// How long the admin, stopped, takes at most to save its persistent sessions, all of it (see [`save_before_exit`]);
/// compose.yaml gives it a little more before Docker kills it.
pub const SAVE_BEFORE_EXIT: Duration = Duration::from_secs(110);

/// Stops every session, all at once, each kept to start again once the password is back (see `resume`), within
/// [`SAVE_BEFORE_EXIT`]: what the admin does as it is stopped, so an update or a restart keeps the sessions it can save
/// in that time (one whose save fails, or that is still starting once the others are taken, is not). Where nothing can
/// be kept for the password (no password ever made the recordings' key pair), the sessions that run from a saved one
/// are stopped all the same, each saved as its stop saves it.
pub async fn save_before_exit(app: &Arc<App>) {
    {
        let _sessions = app.sessions.lock().unwrap();
        app.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    // One deadline for all of it. Starts already under way get a few seconds to be listed; one still restoring its
    // profile after that has done nothing in it yet, so the archive it started from stays as it was.
    let deadline = tokio::time::Instant::now() + SAVE_BEFORE_EXIT;
    let settled = async {
        while app.starting.load(std::sync::atomic::Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(10), settled).await;
    let kept = app.config.demo.is_none() && app.replays.public().is_some();
    let all: Vec<Arc<Session>> = app.sessions.lock().unwrap().values().cloned().collect();
    let (ending, others): (Vec<Arc<Session>>, Vec<Arc<Session>>) =
        all.into_iter().partition(|s| kept || s.profile.is_some());
    let mut stops = tokio::task::JoinSet::new();
    // A passkey a site registered goes to the vault before the admin goes, in a session not kept too (one kept ends
    // its operation as it is saved): it may be the only copy. Beside the saves, within the same deadline.
    for session in others.into_iter().filter(|s| s.agent.passkey.busy()) {
        stops.spawn(async move {
            session.agent.end_passkey().await;
            Ok(())
        });
    }
    if ending.is_empty() && stops.is_empty() {
        return;
    }
    tracing::info!(sessions = ending.len(), kept, "stopping: saving the sessions that run first");
    for session in ending {
        let app = app.clone();
        stops.spawn(async move { end(&app, &session, true).await });
    }
    if tokio::time::timeout_at(deadline, stops.join_all()).await.is_err() {
        tracing::warn!("stopping: not every session was saved in time; a saved one keeps its last save");
    }
}

/// Keeps a stopped session's timeline, scrubbed with its redactions as they stand, for the administrator to read (see
/// `timeline::Runs`); never in the demo.
async fn keep_timeline(app: &App, session: &Session) {
    if app.config.demo.is_some() {
        return;
    }
    session.agent.timeline.push("session", json!({"state": "stopped"}));
    let Some(recording) = session.recording.clone() else { return };
    let stopped = crate::timeline::now_ms();
    let Some(label) = keep_archive(app, session, Some(stopped)).await else {
        tracing::warn!(session = %session.id, "a stopped session's timeline could not be kept");
        return;
    };
    let (store, id) = (app.replays.clone(), session.id.clone());
    let _ = tokio::task::spawn_blocking(move || store.stopped(&id)).await;
    app.runs.keep(crate::timeline::Run {
        id: session.id.clone(),
        started: recording.started,
        stopped,
        label,
        recording,
    });
}

/// Writes `session`'s timeline, scrubbed, into its archive: as it stops, and now and then while it runs, so a crash loses
/// little of it.
pub async fn keep_archive(app: &App, session: &app::Session, stopped: Option<u64>) -> Option<String> {
    let recording = session.recording.clone()?;
    let mut page = session.agent.timeline.page(0);
    page["label"] = json!(label(session));
    let page = timeline_scrubbed(session, page).await;
    // Scrubbed like the rest: a page's address can quote what a person typed.
    let name = page["label"].as_str().unwrap_or_default().to_owned();
    let store = app.replays.clone();
    let (said, profile) = (name.clone(), session.profile.as_ref().map(|p| p.id.clone()));
    let kept = move || recording.keep_timeline(&store, &said, profile.as_deref(), stopped, &page);
    tokio::task::spawn_blocking(kept).await.ok()?;
    Some(name)
}

/// What the admin does for the archives each minute: opens them once the password came, keeps what runs (its timeline
/// when it changed), and holds the limit, as an archive that stopped writing can still be over it.
pub async fn keep_archives(app: &Arc<App>) {
    open_archives(app).await;
    // A session that found no place to start again is tried again.
    start_again(app);
    let sessions: Vec<_> = app.sessions.lock().unwrap().values().cloned().collect();
    for session in sessions {
        if session.recording.is_some() {
            keep_archive(app, &session, None).await;
        }
    }
    let store = app.replays.clone();
    let _ = tokio::task::spawn_blocking(move || store.sweep()).await;
}

/// Starts again the sessions that ran as the admin was last stopped, once the password opened what was kept of them
/// (see `resume`): on its own, as it takes as long as their browsers do.
fn start_again(app: &Arc<App>) {
    if app.replays.unlocked() {
        let app = app.clone();
        tokio::spawn(async move { crate::resume::start_all(&app).await });
    }
}

/// Opens what earlier runs of the admin kept, once a password came (see `replay`), and starts again the sessions that
/// ran as it was last stopped.
pub async fn open_archives(app: &Arc<App>) {
    if app.replays.unlocked() {
        return;
    }
    let Some(kek) = app.auth.lock().unwrap().kek() else { return };
    // On its own: a request that goes away while this runs must not lose what it opened.
    let app = app.clone();
    let _ = tokio::spawn(async move {
        let store = app.replays.clone();
        let Ok(opened) = tokio::task::spawn_blocking(move || store.unlock(&kek)).await else { return };
        let any = !opened.is_empty();
        for (id, recording, stopped, label) in opened {
            let started = recording.started;
            app.runs.keep(crate::timeline::Run { id, started, stopped: stopped.unwrap_or(started), label, recording });
        }
        if any {
            crate::app::list_changed();
        }
        start_again(&app);
    })
    .await;
}

/// What a timeline calls its session: its saved session's name, or the page it started at.
pub fn label(session: &Session) -> String {
    session.profile.as_ref().map_or_else(|| session.url.clone(), |p| p.name.clone())
}

/// A page of `session`'s timeline as an answer gives it: its texts that can quote what a person typed scrubbed with
/// the session's redactions, then cut (see `timeline::put_texts`); its structure is never scrubbed.
pub async fn timeline_scrubbed(session: &Session, mut page: Value) -> Value {
    let texts = json!(crate::timeline::texts(&page));
    let scrubbed = redacted(session, texts, None).await.and_then(|(texts, _)| serde_json::from_value(texts).ok());
    crate::timeline::put_texts(&mut page, scrubbed);
    page
}

/// How an agent's call that the agent did not answer ends: a person holds control, too many calls wait, or the caller
/// was withdrawn (revoked when it may no longer act, else no longer reaching the session).
pub fn refused(app: &App, who: app::Owner, error: agent::CallError) -> Called {
    match error {
        agent::CallError::Blocked => Called::Controlled,
        agent::CallError::Busy => Called::Busy,
        agent::CallError::Withdrawn if app.may_act(who) => Called::Unreached,
        agent::CallError::Withdrawn => Called::Revoked,
        agent::CallError::Failed(why) => Called::Failed(why),
    }
}

/// How one agent call ended.
#[derive(Debug)]
pub enum Called {
    /// The tool's MCP result, with the redaction contract applied.
    Done(Value),
    /// The session was stopped after a failure.
    Stopped,
    /// A person holds control (or a takeover is under way).
    Controlled,
    /// The caller's token was revoked while the call waited for its turn.
    Revoked,
    /// The caller no longer reaches the session (see [`App::reachable`]): the saved profile it reached it through
    /// stopped allowing it while the call waited for its turn.
    Unreached,
    /// Too many calls wait for this session's agent already, or this one waited too long; it asked nothing.
    Busy,
    /// The admin is stopping (an update, a restart), and the session with it: it runs again as another once the admin
    /// is back, which a call to it then names (`session-resumed`).
    AdminStopping,
    Failed(String),
}

/// One tool call on a session's agent for `who`, checked again once the agent admits it (see [`App::may_act`],
/// [`App::reachable`]), and what its answer holds of the agents' memory budget, to give back with the response made of
/// it (see [`respond`]).
/// The agent runs an admitted call as its own task (see `Agent::call`): a caller that disconnects cannot cut it.
pub async fn call(
    app: &App,
    who: app::Owner,
    session: &Session,
    tool: &str,
    arguments: Value,
    call_id: Option<&str>,
) -> (Called, Option<agent::Held>) {
    let (called, held) = call_once(app, who, session, tool, arguments, call_id).await;
    // A session being stopped blocks its agent for good: that is no person's control, which an agent would wait out
    // with `wait_for_control`, but the admin stopping (it runs again as another once the admin is back) or the
    // session ending.
    match called {
        Called::Controlled if session.agent.is_stopped() => {
            let stopping = app.stopping.load(std::sync::atomic::Ordering::SeqCst);
            (if stopping { Called::AdminStopping } else { Called::Unreached }, held)
        }
        called => (called, held),
    }
}

async fn call_once(
    app: &App,
    who: app::Owner,
    session: &Session,
    tool: &str,
    arguments: Value,
    call_id: Option<&str>,
) -> (Called, Option<agent::Held>) {
    // A call an ended chat left waiting does nothing, whatever tool it names.
    if matches!(who, app::Owner::Chat(..)) && !app.may_act(who) {
        return (Called::Revoked, None);
    }
    if session.state.lock().unwrap().failed.is_some() {
        return (Called::Stopped, None);
    }
    let arguments = if arguments.is_null() { json!({}) } else { arguments };
    if let Some(id) = call_id {
        if !crate::tools::known(tool) && !crate::inspect::is_navigate(tool) {
            return (Called::Failed("`call_id` is for the desktop tools and navigate only".into()), None);
        }
        if !crate::calls::valid_id(id) {
            let why = format!("`call_id` is 1 to {} letters, digits, - or _", crate::calls::MAX_ID);
            return (Called::Failed(why), None);
        }
    }
    if crate::person::known(tool) {
        return (crate::person::call(app, who, session, tool, arguments).await, None);
    }
    let caller = caller(app, who);
    // What reads a page, or (Developer tools) runs a script on it: both go to the browser's launcher, not the driver.
    let scripting = crate::inspect::is_script(tool);
    let inspecting = crate::inspect::known(tool);
    let navigating = crate::inspect::is_navigate(tool);
    let passkey = crate::passkeys::known(tool);
    if inspecting
        || scripting
        || navigating
        || passkey
        || crate::agent_files::known(tool)
        || crate::windows::known(tool)
    {
        use crate::timeline::call_event;
        // A navigation's receipt is taken before it waits for its turn, as a desktop call's is (see `calls`).
        let receipt = match receipt_for(session, call_id.filter(|_| navigating), tool, &arguments, &caller) {
            Ok(receipt) => receipt,
            Err(known) => return (known, None),
        };
        // Recorded however the call ends: its caller may leave while it waits for the administrator's answer.
        struct Recording<'a> {
            session: &'a Session,
            event: Option<Value>,
            tool: &'a str,
            action: Value,
            started: std::time::Instant,
            caller: Value,
            call_id: Option<&'a str>,
        }
        impl Drop for Recording<'_> {
            fn drop(&mut self) {
                let left = || call_event(self.tool, &self.action, "left", Some(self.started.elapsed()));
                let mut event = self.event.take().unwrap_or_else(left);
                if let Some(id) = self.call_id {
                    event["call_id"] = json!(id);
                }
                self.session.agent.timeline.push("call", by(event, &self.caller));
            }
        }
        let action = crate::timeline::summary(tool, &arguments);
        let started = std::time::Instant::now();
        let call_id = call_id.filter(|_| navigating);
        let mut recording = Recording { session, event: None, tool, action, started, caller, call_id };
        let mut called = if inspecting {
            crate::inspect::call(app, who, session, arguments).await
        } else if scripting {
            crate::inspect::run(app, who, session, arguments).await
        } else if navigating {
            crate::inspect::navigate(app, who, session, arguments, receipt, &recording.caller).await
        } else if crate::windows::known(tool) {
            crate::windows::call(app, who, session, arguments).await
        } else if passkey {
            crate::passkeys::call(app, who, session, tool, arguments).await
        } else {
            crate::agent_files::call(app, who, session, tool, arguments).await
        };
        if let Called::Done(result) = &mut called {
            told_of_person(session, result);
        }
        // What a person typed, which a page may show, comes out of what it read.
        if (inspecting || scripting || navigating)
            && let Called::Done(result) = called
        {
            called = match redacted_page(session, result, inspecting || navigating).await {
                Some((clean, _)) if inspecting || navigating => Called::Done(crate::inspect::trimmed(clean)),
                Some((clean, _)) => Called::Done(clean),
                None => Called::Controlled,
            };
        }
        let (took, action) = (Some(recording.started.elapsed()), &recording.action);
        recording.event = Some(match &called {
            Called::Done(result) if crate::timeline::tool_failed(result) => call_event(tool, action, "error", took),
            Called::Done(_) => call_event(tool, action, "ok", took),
            Called::Failed(_) => call_event(tool, action, "failed", took),
            Called::Controlled => call_event(tool, action, "blocked", None),
            Called::Busy => call_event(tool, action, "busy", None),
            _ => call_event(tool, action, "withdrawn", None),
        });
        return (called, None);
    }
    let allowed = || app.may_act(who) && app.reachable(who, session);
    // Its receipt is taken before it waits for its turn: the same call sent again meanwhile finds it (see `calls`).
    let receipt = match receipt_for(session, call_id, tool, &arguments, &caller) {
        Ok(receipt) => receipt,
        Err(known) => return (known, None),
    };
    // The call's place is kept until its result or error is scrubbed (see `Agent::place`).
    let Some(mut turn) = session.agent.place() else {
        let action = crate::timeline::summary(tool, &arguments);
        let mut event = crate::timeline::call_event(tool, &action, "busy", None);
        if let Some(id) = call_id {
            event["call_id"] = json!(id);
        }
        session.agent.timeline.push("call", by(event, &caller));
        return (Called::Busy, None);
    };
    let outcome = session.agent.call(&mut turn, tool, arguments, caller, receipt, allowed).await;
    let held = turn.answer();
    let (value, done) = match outcome {
        Ok(result) => (result, true),
        // The controller restarted while the admin stayed up and no longer holds this session: reclaim its containers
        // and release its profile and egress so another session can start.
        Err(agent::CallError::Failed(why)) if crate::controller::is_unknown_session(&why) => {
            drop(turn);
            tracing::error!(session = %session.id, %why, "the controller no longer holds the session; stopping it");
            {
                let mut state = session.state.lock().unwrap();
                if state.failed.is_none() {
                    state.failed = Some(Coded::new(Code::ServerFailed, why));
                }
            }
            let _ = stop(app, session).await;
            return (Called::Stopped, held);
        }
        // What the driver said went wrong, which may quote the page as well.
        Err(agent::CallError::Failed(why)) => (Value::String(why), false),
        Err(error) => return (refused(app, who, error), held),
    };
    // A screenshot it answers with is made smaller first (see `shots`): what follows weighs the answer it is then.
    let value = if done { crate::shots::slimmed(value).await } else { value };
    let Some((mut value, held)) = redacted(session, value, held).await else {
        let why = "the agent's answer would take more memory than is free once redacted";
        return (Called::Failed(why.into()), None);
    };
    if done {
        told_of_person(session, &mut value);
        // A keyboard refused while the browser has several windows: the way out is the agent's to take.
        if crate::windows::refused_for_windows(&value)
            && let Some(content) = value.get_mut("content").and_then(Value::as_array_mut)
        {
            content.push(json!({"type": "text", "text": crate::windows::HINT}));
        }
    }
    (if done { Called::Done(value) } else { Called::Failed(text(value)) }, held)
}

/// The receipt a call made with `call_id` takes before it waits for its turn (none without one), or what answers
/// the call instead: how the first went when that id named this very call before, or why the id cannot be taken.
fn receipt_for(
    session: &Session,
    call_id: Option<&str>,
    tool: &str,
    arguments: &Value,
    caller: &Value,
) -> Result<Option<crate::calls::Reservation>, Called> {
    use crate::calls::Known;
    let Some(id) = call_id else { return Ok(None) };
    let fingerprint = crate::calls::fingerprint(tool, arguments);
    match session.agent.calls.reserve(id, fingerprint, tool, caller) {
        Ok(receipt) => Ok(Some(receipt)),
        Err(Known::Same(receipt)) => Err(Called::Done(repeated(receipt))),
        Err(Known::Other) => {
            let why = "this `call_id` named another call (another tool or other arguments); give this one its own";
            Err(Called::Failed(why.into()))
        }
        Err(Known::Full) => Err(Called::Failed(format!(
            "this session has used {} call ids, all it keeps; call without one, or start another session",
            crate::calls::MAX_RECEIPTS
        ))),
    }
}

/// The answer to a call whose `call_id` named this very call before: its receipt, as a tool result, and that it was
/// not made again (see `calls`).
fn repeated(receipt: Value) -> Value {
    let text = match receipt["state"].as_str() {
        Some("waiting" | "running") => "This call_id names a call that is still running, so it was not sent again. \
            call_status says how it ends; then read the window again (get_window_state) before acting."
            .to_owned(),
        state => format!(
            "This call_id names a call that ran already (it ended: {}), so it was not run again, and its result is not \
             kept. Read the window again (get_window_state) before acting.",
            state.unwrap_or("unknown")
        ),
    };
    json!({"content": [{"type": "text", "text": text}, {"type": "text", "text": receipt.to_string()}], "isError": false})
}

/// What the agent's first result after a person held control adds (see [`told_of_person`]).
pub const PERSON_ACTED: &str = "Note: a person held control of this session since your last call and may have \
    changed the page. Read the window again (get_window_state) before acting on what you saw before.";

/// What the agent is told once a person skipped its request.
pub const PERSON_SKIPPED: &str = "Note: the person skipped your request and will not do it. Go on without them: try \
    another way to do the task, and do not ask them for the same thing again.";

/// What the agent's first result adds after its session started again (see `resume`).
pub const RESUMED: &str = "Note: the server was restarted (an update, say) and this session was started again: its \
    tabs came back with their pages loaded again, and what a page held unsaved is gone. Read the window again \
    (get_window_state) before acting on what you saw before.";

/// What the agent's first result after the browser refused a new tab adds: the limit, and the agent's way on.
pub fn tab_refused(limit: u16) -> String {
    format!(
        "Note: this session keeps at most {limit} browser tabs, so a new tab was closed as it opened. Close a tab you \
        no longer need (Ctrl+W on it, or its close button), then open the page again."
    )
}

/// What the agent's first result after a tab's page crashed adds: that the browser had reached its memory limit, when
/// the launcher found so (`memory`: the page's process was killed and the kernel's count of its kills for that limit
/// had grown), and the agent's way on. The tab stays, on the browser's error page.
pub fn tab_crashed(memory: bool) -> &'static str {
    if memory {
        "Note: a browser tab's page crashed after the browser reached this session's memory limit. Its tab shows an \
        error page: reload it (F5) or open another address in it. A page that keeps loading content as you scroll, \
        and tabs left open, use that memory up: close the tabs you no longer need."
    } else {
        "Note: a browser tab's page crashed. Its tab shows an error page: reload it (F5) or open another address in it."
    }
}

/// Adds [`RESUMED`], [`PERSON_ACTED`], [`PERSON_SKIPPED`], [`tab_refused`] and [`tab_crashed`] to a tool's result once
/// each, and forgets them.
fn told_of_person(session: &Session, result: &mut Value) {
    let (again, acted, skipped, refused, crashed) = {
        let mut state = session.state.lock().unwrap();
        // Told once the agent holds control again; a result that comes back while a person holds it keeps them.
        if state.holder.is_some() {
            return;
        }
        (
            std::mem::take(&mut state.resumed),
            std::mem::take(&mut state.person_acted),
            std::mem::take(&mut state.person_skipped),
            state.tab_refused.take(),
            state.tab_crashed.take(),
        )
    };
    if let Some(content) = result.get_mut("content").and_then(Value::as_array_mut) {
        for (told, text) in [(again, RESUMED), (acted, PERSON_ACTED), (skipped, PERSON_SKIPPED)] {
            if told {
                content.push(json!({"type": "text", "text": text}));
            }
        }
        if let Some(limit) = refused {
            content.push(json!({"type": "text", "text": tab_refused(limit)}));
        }
        if let Some(memory) = crashed {
            content.push(json!({"type": "text", "text": tab_crashed(memory)}));
        }
    }
}

/// `body` as a JSON response. `held`, what the agent's answer it was made of holds of the agents' budget, comes down to
/// what the response's bytes take once `body` is serialized and dropped, and goes back with those bytes: once hyper has
/// written the last of them, or dropped them with their connection (see `agent::ANSWERS`), which a client that stops
/// reading keeps only until a write to it has waited past the deadline (see `deadline`).
pub fn respond(status: StatusCode, body: Value, held: Option<agent::Held>) -> Response {
    let (bytes, held) = encoded(body, false, held);
    // Hyper keeps the body's bytes themselves, never a copy, until they are written: the share goes with them.
    let body = Body::from(Bytes::from_owner(Answer { bytes, _held: held }));
    (status, [(header::CONTENT_TYPE, HeaderValue::from_static("application/json"))], body).into_response()
}

/// `body` as JSON bytes, followed by a line feed when `line` says so (as the local socket writes its messages), and what
/// `held`, the share of the agents' budget of the agent's answer it was made of, comes down to once `body` is dropped:
/// what those bytes take (see `agent::serialized`), to go with them until they are written.
pub fn encoded(body: Value, line: bool, held: Option<agent::Held>) -> (Vec<u8>, Option<agent::Held>) {
    let mut bytes = serde_json::to_vec(&body).expect("JSON values encode");
    drop(body);
    if line {
        bytes.push(b'\n');
    }
    // Kept at its length: `to_vec` writes into a buffer that doubles as it grows and keeps all of it, which made a
    // 10.6 MiB answer take 18.3 MiB. glibc shrinks a block that large in place, without copying it.
    bytes.shrink_to_fit();
    let held = held.map(|held| agent::serialized(held, bytes.len()));
    (bytes, held)
}

/// A response's bytes and what they hold of the agents' budget, given back when the last reference to them is dropped.
struct Answer {
    bytes: Vec<u8>,
    _held: Option<agent::Held>,
}

impl AsRef<[u8]> for Answer {
    fn as_ref(&self) -> &[u8] {
        &self.bytes
    }
}

/// The one permit to scrub an agent result (see [`redacted`]).
static SCRUBBING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// `value` with the session's redaction contract applied, its matcher built, off the async workers and outside the
/// session's lock but for taking the contract and keeping the matcher built for the next call: a full set takes tens
/// of milliseconds to build and a result of tens of MiB takes seconds to scrub, while every session's relay, login and
/// API request share those workers (a single one under the admin's CPU quota), and every viewer's relay takes that lock
/// for each message.
///
/// One result is scrubbed at a time, all sessions together: what scrubbing takes besides the result (the matcher, the
/// scrubbed copy) is held once, and the admin's one CPU does one at a time anyway. The permit goes with the work, so a
/// caller that leaves frees it only once that work is done; so does `held`, what the value holds of the agents' budget,
/// which comes back with it grown to what the scrubbed value takes as JSON (see `Held::grown`), or none at all, with
/// no value, when that growth is not free.
pub async fn redacted(
    session: &Session,
    value: Value,
    held: Option<agent::Held>,
) -> Option<(Value, Option<agent::Held>)> {
    redacted_as(session, value, held, false).await
}

/// As [`redacted`], of what a call read: a page's reading (`page`) first has each of its texts made what an agent may
/// read of it up to its bound (see `inspect::heads`).
async fn redacted_page(session: &Session, value: Value, page: bool) -> Option<(Value, Option<agent::Held>)> {
    redacted_as(session, value, None, page).await
}

async fn redacted_as(
    session: &Session,
    value: Value,
    held: Option<agent::Held>,
    page: bool,
) -> Option<(Value, Option<agent::Held>)> {
    let permit = SCRUBBING.acquire().await.expect("never closed");
    let scrub = session.state.lock().unwrap().redactions.scrub();
    let (scrub, built, value, held, length) = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let (scrub, built, value) = scrubbed(scrub, value, page);
        // Counted only for a value that holds a share, in one pass that writes nothing.
        let length = held.as_ref().map(|_| encoded_length(&value));
        (scrub, built, value, held, length)
    })
    .await
    .unwrap_or_else(|e| std::panic::resume_unwind(e.into_panic()));
    if built {
        session.state.lock().unwrap().redactions.install(&scrub);
    }
    let held = match held.zip(length) {
        Some((held, length)) => Some(held.grown(length)?),
        None => None,
    };
    Some((value, held))
}

/// How many bytes `value` takes as JSON, counted without writing them anywhere.
fn encoded_length(value: &Value) -> usize {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 += bytes.len();
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).expect("JSON values encode");
    count.0
}

/// `value` with `scrub` applied, and whether its matcher was built for it.
fn scrubbed(mut scrub: Scrub, mut value: Value, page: bool) -> (Scrub, bool, Value) {
    let built = scrub.build();
    if page {
        crate::inspect::heads(&mut scrub, &mut value);
    }
    scrub.apply(&mut value);
    (scrub, built, value)
}

/// A scrubbed string as text: scrubbing a string leaves a string. The driver's error comes as JSON text, in which a
/// recorded string is found escaped too (see `Scrub::scrub`).
fn text(value: Value) -> String {
    let Value::String(text) = value else { unreachable!("a scrubbed string is a string") };
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_s_rates_default_to_the_cheapest_and_stay_within_the_installation_s_maximum() {
        let fps = |idle, max| Fps { idle, max };
        // Left out: 5 unwatched and 30 watched, or the maximum when that is lower.
        assert_eq!(Fps::default().within(60, 60).unwrap(), (5, 30));
        assert_eq!(Fps::default().within(15, 15).unwrap(), (5, 15));
        assert_eq!(Fps::default().within(5, 5).unwrap(), (5, 5));
        assert_eq!(fps(Some(10), None).within(60, 60).unwrap(), (10, 30));
        assert_eq!(fps(None, Some(60)).within(60, 60).unwrap(), (5, 60));
        assert_eq!(fps(Some(30), Some(30)).within(30, 30).unwrap(), (30, 30));
        // Outside the range, over the maximum, or more unwatched than watched: refused, with the range it takes.
        for (idle, max, cap) in [(None, Some(61), 60), (None, Some(31), 30), (Some(4), None, 60), (None, Some(4), 60)] {
            let why = fps(idle, max).within(cap, cap).unwrap_err();
            assert_eq!(why.code, Code::BadRequest, "{idle:?} {max:?} {cap}");
            assert!(why.why.contains(&format!("from 5 to {cap}")), "{}", why.why);
        }
        assert!(fps(Some(31), None).within(60, 60).is_err());
        assert!(fps(Some(20), Some(10)).within(60, 60).is_err());
        assert!(fps(None, Some(256 + 30)).within(60, 60).is_err(), "not taken as the rate its low byte spells");
        assert!(fps(Some(u32::MAX), None).within(60, 60).is_err());
        // The installation's idle maximum holds the unwatched rate, whatever the watched one.
        assert_eq!(fps(Some(10), Some(60)).within(60, 10).unwrap(), (10, 60));
        assert_eq!(Fps::default().within(60, 10).unwrap(), (5, 30));
        let why = fps(Some(11), Some(60)).within(60, 10).unwrap_err();
        assert!(why.why.ends_with("to max_fps, 10 at the most"), "{}", why.why);
        // What a session had starts it again, within maximums that changed since; a record without them, the defaults.
        assert_eq!(Fps::kept(10, 60, 30, 30).within(30, 30).unwrap(), (10, 30));
        assert_eq!(Fps::kept(45, 60, 30, 30).within(30, 30).unwrap(), (30, 30));
        assert_eq!(Fps::kept(5, 3, 60, 60).within(60, 60).unwrap(), (5, 5));
        assert_eq!(Fps::kept(30, 60, 60, 10).within(60, 10).unwrap(), (10, 60));
        assert_eq!(Fps::kept(0, 0, 60, 60).within(60, 60).unwrap(), (5, 30));
        // With CDP, the maximums where no rate is named, a session kept from before it kept them among those; a
        // rate that is named holds.
        assert_eq!(Fps::default().started(true, 60, 60).unwrap(), (60, 60));
        assert_eq!(Fps::default().started(true, 60, 10).unwrap(), (10, 60));
        assert_eq!(Fps::default().started(true, 20, 20).unwrap(), (20, 20));
        assert_eq!(Fps::kept(0, 0, 60, 60).started(true, 60, 60).unwrap(), (60, 60));
        assert_eq!(fps(Some(5), None).started(true, 60, 60).unwrap(), (5, 60));
        assert_eq!(fps(None, Some(30)).started(true, 60, 60).unwrap(), (30, 30));
        assert_eq!(fps(Some(5), Some(30)).started(true, 60, 60).unwrap(), (5, 30));
        assert_eq!(Fps::default().started(false, 60, 60).unwrap(), (5, 30));
    }

    #[test]
    fn a_start_url_is_refused_here_as_the_controller_would_refuse_it() {
        assert_eq!(target(" https://example.com/ ").unwrap(), "https://example.com/");
        assert_eq!(target("http://user@[::1]:8080/?q=x").unwrap(), "http://user@[::1]:8080/?q=x");
        // An empty page, and nothing else of that scheme.
        assert_eq!(target(" about:blank ").unwrap(), "about:blank");
        let hostless = ["https://", "http:///x", "https://?q=x", "https://#top", "https://user@/x", "https://:443/"];
        let malformed =
            ["ftp://e.test", "https://e.test/a b", "https://e.test/\u{7f}", "about:blank#x", "about:settings"];
        for bad in hostless.into_iter().chain(malformed) {
            let why = target(bad).unwrap_err();
            assert_eq!((why.code, why.json()["max"].clone()), (Code::BadUrl, json!(MAX_URL)), "{bad:?}");
        }
    }

    #[tokio::test]
    async fn one_result_is_scrubbed_at_a_time() {
        let session = Arc::new(Session::test("abc", app::Owner::Admin, app::Features::default()));
        session.state.lock().unwrap().redactions.keep("hunter2-secret");
        let held = SCRUBBING.acquire().await.unwrap();
        let waiting = tokio::spawn({
            let session = session.clone();
            async move { redacted(&session, json!("a hunter2-secret"), None).await.unwrap().0 }
        });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!waiting.is_finished(), "it waits for the permit");
        drop(held);
        assert_eq!(waiting.await.unwrap(), "a [redacted]");
        assert!(!session.state.lock().unwrap().redactions.scrub().build(), "its matcher is kept");
    }

    #[tokio::test]
    async fn a_scrubbed_answer_holds_what_its_bytes_take_or_fails_when_that_is_not_free() {
        let budget: &'static agent::Budget = Box::leak(Box::new(agent::Budget::new(1000)));
        let mut session = Session::test("abc", app::Owner::Admin, app::Features::default());
        session.agent = agent::Agent::on(
            "abc".into(),
            crate::controller::Controller::new("/nonexistent".into()),
            "/nonexistent".into(),
            budget,
        );
        session.state.lock().unwrap().redactions.keep("abcd");
        // Some 100 KiB of text, a recorded value every five bytes: more than twice as long once scrubbed.
        let text = || json!("abcd ".repeat(20 * 1024));
        let (value, held) = redacted(&session, text(), Some(budget.take(110).unwrap())).await.unwrap();
        let length = serde_json::to_vec(&value).unwrap().len();
        assert!(length > 2 * 100 * 1024, "{length}");
        assert_eq!(held.as_ref().unwrap().kib(), length.div_ceil(1024), "the growth is held too");
        let response = respond(StatusCode::OK, value, held);
        assert_eq!(budget.free(), 1000 - length.div_ceil(1024));
        drop(response);
        // With less free than the growth, the answer goes, and so does its share.
        let others = budget.take(800).unwrap();
        assert!(redacted(&session, text(), Some(budget.take(110).unwrap())).await.is_none());
        assert_eq!(budget.free(), 200);
        drop(others);
    }

    #[tokio::test]
    async fn a_response_is_its_body_s_json() {
        let response = respond(StatusCode::BAD_GATEWAY, json!({"error": "a \"quoted\" why"}), None);
        assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(response.headers()[header::CONTENT_TYPE], "application/json");
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await.unwrap();
        assert_eq!(&bytes[..], br#"{"error":"a \"quoted\" why"}"#);
    }

    #[tokio::test]
    async fn an_answer_holds_what_its_bytes_take_of_the_budget_until_the_last_of_them_is_dropped() {
        use axum::body::HttpBody;
        let budget: &'static agent::Budget = Box::leak(Box::new(agent::Budget::new(1000)));
        let held = budget.take(100).unwrap();
        // A little over 10 KiB once serialized.
        let response = respond(StatusCode::OK, json!({"text": "a".repeat(10 * 1024)}), Some(held));
        assert_eq!(budget.free(), 1000 - 11, "the value is gone, its bytes keep their share");
        let mut body = response.into_body();
        let frame = std::future::poll_fn(|cx| std::pin::Pin::new(&mut body).poll_frame(cx)).await.unwrap().unwrap();
        let bytes = frame.into_data().unwrap();
        drop(body);
        assert_eq!(budget.free(), 1000 - 11, "bytes taken from the body but not yet written still count");
        assert_eq!(bytes.len(), 10 * 1024 + 11);
        drop(bytes);
        assert_eq!(budget.free(), 1000);
    }

    #[tokio::test]
    async fn a_call_queued_before_its_saved_session_stops_allowing_its_caller_is_unreached_and_asks_nothing() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (controller, ops, _dir) = agent::tests::fake_controller("unreached", Some(barrier.clone())).await;
        let agent = agent::Agent::new("abc".into(), controller, "/nonexistent/display.sock".into());
        let app = app::test_app(false);
        let kek = crate::keys::derive("correct horse battery", &[1; crate::keys::SALT]);
        let id = app.profiles.lock().unwrap().create("x.com", Some(&kek)).unwrap()["id"].as_str().unwrap().to_owned();
        let allow = |allowed: &[String]| app.profiles.lock().unwrap().update(&id, None, Some(allowed)).unwrap();
        allow(&["local".into()]);
        // The person resumed it from the admin page.
        let url = "https://example.com/".to_owned();
        let mut session =
            Session::new("abc".into(), url, false, None, app::Owner::Admin, app::Features::default(), agent);
        let reserved = app.profiles.lock().unwrap().reserve(app::Owner::Admin, &id, "abc", Some(&kek));
        session.profile = Some(reserved.unwrap());
        let session = Arc::new(session);
        let calling = || {
            let (app, session) = (Arc::clone(&*app), session.clone());
            tokio::spawn(async move { call(&app, app::Owner::Local, &session, "click", json!({}), None).await.0 })
        };
        // The first call holds the agent while the driver works on it; the second waits for its turn behind it.
        let first = calling();
        let asked = agent::tests::recorded(&ops, "tools/call");
        tokio::time::timeout(Duration::from_secs(10), asked).await.expect("the first call was asked");
        let second = calling();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!second.is_finished(), "it waits for its turn");
        allow(&[]);
        barrier.wait().await;
        assert!(matches!(first.await.unwrap(), Called::Done(_)), "the call admitted before goes on");
        let second = tokio::time::timeout(Duration::from_secs(10), second).await.expect("answered at once");
        assert!(matches!(second.unwrap(), Called::Unreached));
        assert_eq!(ops.lock().unwrap().iter().filter(|o| *o == "tools/call").count(), 1, "the driver was asked once");
    }

    #[tokio::test]
    async fn a_call_on_a_session_being_stopped_is_answered_as_the_admin_stopping_or_no_session_never_as_control() {
        let (controller, _ops, _dir) = agent::tests::fake_controller("stopping", None).await;
        let agent = agent::Agent::new("abc".into(), controller, "/nonexistent/display.sock".into());
        let app = app::test_app(false);
        let url = "https://example.com/".to_owned();
        let session = Session::new("abc".into(), url, false, None, app::Owner::Local, app::Features::default(), agent);
        let session = Arc::new(session);
        let called = |tool: &'static str| {
            let (app, session) = (Arc::clone(&*app), session.clone());
            async move { call(&app, app::Owner::Local, &session, tool, json!({}), None).await.0 }
        };
        // A person's control is still that.
        session.agent.claim_if_idle(None);
        assert!(matches!(called("click").await, Called::Controlled));
        // The admin stopping for an update stops the session with it: the agent is told so, for a desktop tool, a
        // page's reading or a file tool alike.
        session.agent.detach();
        app.stopping.store(true, std::sync::atomic::Ordering::SeqCst);
        for tool in ["click", "inspect_page", "list_files"] {
            assert!(matches!(called(tool).await, Called::AdminStopping), "{tool}");
        }
        // Stopped otherwise: the session is going away.
        app.stopping.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(called("click").await, Called::Unreached));
    }

    #[tokio::test]
    async fn a_call_sent_again_with_its_call_id_is_answered_with_how_the_first_went_and_made_once() {
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let (controller, ops, _dir) = agent::tests::fake_controller("again", Some(barrier.clone())).await;
        let agent = agent::Agent::new("abc".into(), controller, "/nonexistent/display.sock".into());
        let app = app::test_app(false);
        let url = "https://example.com/".to_owned();
        let session = Session::new("abc".into(), url, false, None, app::Owner::Local, app::Features::default(), agent);
        let session = Arc::new(session);
        let calling = |arguments: Value, id: Option<&'static str>| {
            let (app, session) = (Arc::clone(&*app), session.clone());
            tokio::spawn(async move { call(&app, app::Owner::Local, &session, "click", arguments, id).await.0 })
        };
        let said = |called: Called| match called {
            Called::Done(result) => result["content"][0]["text"].as_str().unwrap_or_default().to_owned(),
            Called::Failed(why) => why,
            _ => panic!("answered"),
        };
        let asked = || ops.lock().unwrap().iter().filter(|o| *o == "tools/call").count();
        // The first holds the driver; the same call sent again meanwhile is not made, and says it runs.
        let first = calling(json!({"x": 1, "y": 2}), Some("buy"));
        let reached = agent::tests::recorded(&ops, "tools/call");
        tokio::time::timeout(Duration::from_secs(10), reached).await.expect("the first call was asked");
        assert_eq!(session.agent.calls.running()[0]["call_id"], "buy", "listed as running");
        let again = calling(json!({"y": 2, "x": 1}), Some("buy")).await.unwrap();
        assert!(said(again).contains("still running"));
        let other = calling(json!({"x": 9}), Some("buy")).await.unwrap();
        assert!(said(other).contains("another call"));
        barrier.wait().await;
        assert!(matches!(first.await.unwrap(), Called::Done(_)));
        // Once it ended: how it went, still not made again.
        let after = calling(json!({"x": 1, "y": 2}), Some("buy")).await.unwrap();
        assert!(said(after).contains("ended: ok"), "said how it went");
        assert_eq!(asked(), 1, "the driver was asked once");
        assert_eq!(session.agent.calls.receipt("buy").unwrap()["state"], "ok");
        assert!(session.agent.calls.running().is_empty());
        let recent = session.agent.timeline.page(0)["events"].clone();
        assert_eq!(
            recent.as_array().unwrap().iter().filter(|e| e["call_id"] == "buy").count(),
            1,
            "one call, recorded once"
        );
        // Ids are checked, and only the desktop tools take one.
        let bad = call(&app, app::Owner::Local, &session, "click", json!({}), Some("not ok")).await.0;
        assert!(said(bad).contains("letters, digits"));
        let person = call(&app, app::Owner::Local, &session, "wait_for_control", json!({}), Some("w")).await.0;
        assert!(said(person).contains("desktop tools and navigate only"));
    }

    #[test]
    fn a_driver_error_loses_what_the_person_typed_even_when_escaped() {
        let mut redactions = crate::redact::Redactions::default();
        redactions.keep("pa\"ss\\word");
        let shown = |why: String| text(scrubbed(redactions.scrub(), Value::String(why), false).2);
        let error = json!({"code": -32000, "message": "no field named pa\"ss\\word"}).to_string();
        let error = shown(error);
        assert!(!error.contains("word") && error.contains("[redacted]"), "{error}");
        assert_eq!(shown("agent: pa\"ss\\word".into()), "agent: [redacted]");
    }

    #[tokio::test]
    async fn a_session_a_restarted_controller_no_longer_holds_is_stopped_and_releases_its_profile() {
        use tokio::io::AsyncWriteExt;
        let dir = crate::private::test_dir("restarted-controller");
        let ops = Arc::new(std::sync::Mutex::new(Vec::new()));
        let recorded = ops.clone();
        let controller = crate::controller::fake(dir.join("controller.sock"), move |request, mut stream| {
            let recorded = recorded.clone();
            async move {
                let op = request["op"].as_str().unwrap_or_default().to_owned();
                recorded.lock().unwrap().push(op.clone());
                let reply = match op.as_str() {
                    "stop_session" => {
                        json!({"ok": true, "reclaimed": {"containers": [], "networks": [], "volumes": []}})
                    }
                    _ => json!({"ok": false, "error": "unknown session"}),
                };
                let mut bytes = serde_json::to_vec(&reply).unwrap();
                bytes.push(b'\n');
                stream.get_mut().write_all(&bytes).await.unwrap();
            }
        });
        let agent = agent::Agent::new("abc".into(), controller.clone(), dir.join("display.sock"));
        let app = app::test_app_with(false, controller);
        let kek = crate::keys::derive("correct horse battery", &[1; crate::keys::SALT]);
        let profile_id =
            app.profiles.lock().unwrap().create("x.com", Some(&kek)).unwrap()["id"].as_str().unwrap().to_owned();
        app.profiles.lock().unwrap().update(&profile_id, None, Some(&["local".into()])).unwrap();

        let mut session = Session::new(
            "abc".into(),
            "https://example.com/".into(),
            false,
            None,
            app::Owner::Local,
            app::Features::default(),
            agent,
        );
        let reserved = app.profiles.lock().unwrap().reserve(app::Owner::Local, &profile_id, "abc", Some(&kek)).unwrap();
        session.profile = Some(reserved);
        let session = Arc::new(session);
        app.sessions.lock().unwrap().insert("abc".into(), session.clone());

        let (called, _) = call(&app, app::Owner::Local, &session, "list_windows", json!({}), None).await;
        assert!(matches!(called, Called::Stopped), "{called:?}");
        assert!(app.session("abc").is_none(), "the unheld session is removed");
        assert!(ops.lock().unwrap().iter().any(|op| op == "stop_session"), "its labelled resources are reclaimed");
        assert!(
            app.profiles.lock().unwrap().reserve(app::Owner::Local, &profile_id, "def", Some(&kek)).is_ok(),
            "its saved profile is free for a fresh session"
        );
    }
}
