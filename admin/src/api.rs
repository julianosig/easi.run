//! The admin application's HTTP API and its WebSocket viewer endpoint. Every state change a login makes needs that
//! live login, the exact origin, and its CSRF token (see `auth`); setting the password, logging in and its second step
//! need the exact origin alone, and agents' routes their token. A viewer upgrade needs the exact origin and a live
//! login.
//! A download is fetched with the single-use ticket its holder was given, by the same login, while that viewer still
//! holds control at the ticket's epoch; the response is checked again before every piece.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Path, Query, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post, put};
use axum::{Json, Router};
use display_protocol::frame;
use egress::check::{CheckOutcome, CheckReason};
use serde::Deserialize;
use serde_json::{Value, json};
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;

use crate::app::{App, Locale, Network, Session};
use crate::auth::{Auth, LoginKey, Opened, Refusal};
use crate::coded::{Code, Coded};
use crate::service::{Called, Start, describe, session_id, stop};
use crate::{agent, app, auth, keys, relay, service};

pub type Shared = Arc<App>;
/// Every route, the static admin page, and the security headers every response carries.
pub fn router(app: Shared) -> Router {
    let static_path = app.config.static_path.clone();
    // Only the pages the demo names may frame it; nothing frames any other installation.
    let ancestors =
        if app.config.frame_ancestors.is_empty() { "'none'".to_owned() } else { app.config.frame_ancestors.join(" ") };
    // The page may also reach the direct path's address (WebTransport is governed by connect-src).
    let mut connect = app.udp.as_ref().map_or_else(|| "'self'".to_owned(), |udp| format!("'self' {}", udp.origin()));
    // An installation's page also reads the latest release (see `me`).
    if app.config.release.is_some() && app.config.demo.is_none() {
        connect = format!("{connect} {}", crate::app::RELEASES);
    }
    let policy = format!(
        "default-src 'self'; script-src 'self'; style-src 'self'; img-src 'self' blob: data:; connect-src {connect}; \
         frame-ancestors {ancestors}; base-uri 'none'; form-action 'self'"
    );
    let router = Router::new()
        .route("/api/status", get(status))
        .route("/api/enroll", post(enroll))
        .route("/api/login", post(login))
        .route("/api/login/code", post(login_code))
        .route("/api/login/passkey", post(begin_passkey_sign_in))
        .route("/api/login/passkey/finish", post(finish_passkey_sign_in))
        .route("/api/demo/switch", post(demo_switch))
        .route("/api/logout", post(logout))
        .route("/api/me", get(me))
        .route("/api/egresses", get(list_egresses).post(create_egress))
        .route("/api/egresses/options", get(egress_options))
        .route("/api/egresses/check", post(check_draft))
        .route("/api/egresses/{id}", axum::routing::patch(update_egress).delete(delete_egress))
        .route("/api/egresses/{id}/check", post(check_egress))
        .route("/api/sessions", get(list_sessions).post(create_session))
        .route("/api/sessions/{id}", axum::routing::delete(stop_session))
        .route("/api/sessions/{id}/control", post(take_control))
        .route("/api/sessions/{id}/release", post(give_back))
        .route("/api/sessions/{id}/settings", put(set_settings))
        .route("/api/sessions/{id}/network", put(set_network))
        .route("/api/sessions/{id}/agent", post(agent_call).layer(DefaultBodyLimit::max(crate::tools::BODY_LIMIT)))
        .route("/api/sessions/{id}/stats", get(stats))
        .route("/api/sessions/{id}/timeline", get(timeline))
        .route("/api/sessions/{id}/replay", get(replay_index))
        .route("/api/sessions/{id}/replay/frames", get(replay_frames))
        .route("/api/sessions/{id}/replay/{segment}", get(replay_segment))
        .route("/api/sessions/{id}/picture", get(picture).head(no_head))
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", axum::routing::delete(forget_run))
        .route("/api/sessions/{id}/help", axum::routing::delete(dismiss_help))
        .route("/api/notifications", get(notifications).put(set_notifications).delete(remove_notifications))
        .route("/api/notifications/test", post(test_notifications))
        .route("/api/sessions/{id}/asks", get(list_asks))
        .route("/api/sessions/{id}/asks/{ask}", post(answer_ask))
        .route("/api/agent-files", get(agent_files).put(set_agent_files))
        .route("/api/replay-quality", get(replay_quality).put(set_replay_quality))
        .route("/api/sessions/{id}/files/{ticket}", get(download).head(no_head))
        // A WebSocket is asked for with GET over HTTP/1.1 and with CONNECT over HTTP/2 (see `server`).
        .route("/ws/sessions/{id}", any(watch))
        .route("/api/tokens", get(list_tokens).post(create_token))
        .route("/api/tokens/{id}", put(update_token).delete(revoke_token))
        .route("/api/profiles", get(list_profiles).post(create_profile))
        .route("/api/profiles/unlock", post(unlock_profiles))
        .route("/api/profiles/{id}", put(update_profile).delete(delete_profile))
        .route("/api/security", get(security))
        .route("/api/security/app", post(begin_app))
        .route("/api/security/app/confirm", post(confirm_app))
        .route("/api/security/app/remove", post(remove_app))
        .route("/api/security/recovery", post(new_recovery_codes))
        .route("/api/security/passkeys", post(begin_passkey))
        .route("/api/security/passkeys/finish", post(finish_passkey))
        .route("/api/security/passkeys/{id}/remove", post(remove_passkey))
        .route("/api/chat-accounts", get(crate::chat::list).post(crate::chat::create))
        .route("/api/chat-accounts/{id}", axum::routing::delete(crate::chat::remove))
        .route("/api/sessions/{id}/chat", post(crate::chat::start).delete(crate::chat::stop))
        .route("/api/sessions/{id}/chat/folder", get(crate::chat::folder))
        .route("/api/sessions/{id}/chat/collaborate", axum::routing::put(crate::chat::collaborate))
        .route("/api/sessions/{id}/chat/pictures", post(crate::chat::picture))
        .route("/ws/sessions/{id}/chat", any(crate::chat::terminal))
        .route("/ws/updates", any(crate::updates::updates))
        .merge(crate::agent_api::routes())
        .route("/mcp", post(crate::mcp::endpoint).layer(DefaultBodyLimit::max(crate::tools::BODY_LIMIT)))
        .nest_service("/sdk", static_files(&app.config.sdk_dir));
    // The web client at the root, or under its own path: there `/demo` itself sends the browser on to `/demo/`, where
    // the page's relative links resolve.
    let mut client = static_files(&app.config.static_dir);
    if static_path != "/" {
        let at = static_path.clone();
        client = client.layer(axum::middleware::from_fn(move |request, next| to_slash(at.clone(), request, next)));
    }
    // Outside the demo, which its tunnel reaches at its one address and which has no password.
    if app.config.demo.is_none() {
        let origin = app.config.origin.clone();
        client = client.layer(axum::middleware::from_fn(move |request, next| to_origin(origin.clone(), request, next)));
        if let Some(link) = preload_link(&app.config.static_dir) {
            client = client.layer(axum::middleware::from_fn(move |request, next| preload(link.clone(), request, next)));
        }
    }
    let router =
        if static_path == "/" { router.fallback_service(client) } else { router.nest_service(&static_path, client) };
    router
        .layer(axum::middleware::from_fn(tell_lists))
        .layer(DefaultBodyLimit::max(64 * 1024))
        .layer(SetResponseHeaderLayer::overriding(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_str(&policy).expect("the origins were checked at startup"),
        ))
        .layer(SetResponseHeaderLayer::overriding(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff")))
        .layer(SetResponseHeaderLayer::overriding(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer")))
        // An installation's pages, the public demo's too, are never meant for search engines.
        .layer(SetResponseHeaderLayer::overriding(
            header::HeaderName::from_static("x-robots-tag"),
            HeaderValue::from_static("noindex"),
        ))
        .layer(SetResponseHeaderLayer::overriding(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        ))
        // The page and its script are revalidated on every load (an unchanged file costs a 304), so a page loaded after
        // an update speaks its protocol; a tab already open keeps the script it loaded until it reloads.
        .layer(SetResponseHeaderLayer::if_not_present(header::CACHE_CONTROL, HeaderValue::from_static("no-cache")))
        .with_state(app)
}

/// A page of the web client asked for at another address than the admin's own (`https://127.0.0.1:9443` for
/// `https://localhost:9443`, another tunnel port, the server's IP): sent on to the same path and query at `origin`,
/// where its login and every change belong. A browser keeps the address's fragment across a redirect, so a watch link
/// opened at the other address still names its session. The target is always `origin` (`ADMIN_ORIGIN`), with only the
/// request's path after it, never a host the request names. A request that names no host passes, as nothing says it
/// is elsewhere.
async fn to_origin(origin: String, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let named = request
        .uri()
        .authority()
        .map(|a| a.as_str().to_owned())
        .or_else(|| request.headers().get(header::HOST).and_then(|h| h.to_str().ok()).map(str::to_owned));
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    // As a browser would serialize it (host lowercased, no default port), so the admin's own address in another
    // spelling is not sent on to itself.
    let here = |host: &str| url::Url::parse(&format!("https://{host}")).ok().map(|u| u.origin().ascii_serialization());
    if !safe || named.is_none_or(|host| here(&host).as_deref() == Some(origin.as_str())) {
        return next.run(request).await;
    }
    let uri = request.extensions().get::<axum::extract::OriginalUri>().map_or(request.uri(), |o| &o.0);
    let target = format!("{origin}{}", uri.path_and_query().map_or("/", |p| p.as_str()));
    match HeaderValue::from_str(&target) {
        Ok(location) => (StatusCode::TEMPORARY_REDIRECT, [(header::LOCATION, location)]).into_response(),
        Err(_) => error(StatusCode::BAD_REQUEST, Code::BadRequest, "bad address"),
    }
}

/// The files under `dir`, with their headers (see [`statics_headers`]). The client's build writes a Brotli and a gzip
/// copy beside each text file (client/scripts/build.mjs --compress).
fn static_files(dir: &std::path::Path) -> Router {
    Router::new()
        .fallback_service(ServeDir::new(dir).precompressed_br().precompressed_gzip())
        .layer(axum::middleware::from_fn(statics_headers))
}

/// A static file's answer says it depends on `Accept-Encoding` (a compressed copy may answer it), and one under
/// `hashed/`, where the client's build puts every file whose name carries a hash of its contents, may be kept for a
/// year: an update gives it another name, which the page, revalidated on every load, names. A custom client's files
/// (`ADMIN_STATIC`) are kept only if it puts them there too.
async fn statics_headers(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let hashed = request.uri().path().starts_with("/hashed/");
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    if hashed && (response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    }
    response
}

/// The page's `Link` to the administrator's views' file, which the client's build names in `preload`
/// (client/vite.config.ts): the browser then fetches it with the page's script, rather than once the admin has said
/// it is no demo. None when the file is missing or names anything but a hashed script.
fn preload_link(static_dir: &std::path::Path) -> Option<HeaderValue> {
    let named = std::fs::read_to_string(static_dir.join("preload")).ok()?;
    let name = named.trim();
    let file = name.strip_prefix("hashed/")?.strip_suffix(".js")?;
    if file.is_empty() || !file.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    HeaderValue::from_str(&format!("<./{name}>; rel=modulepreload")).ok()
}

async fn preload(link: HeaderValue, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let page = matches!(request.uri().path(), "/" | "/index.html");
    let mut response = next.run(request).await;
    if page && (response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED) {
        response.headers_mut().insert(header::LINK, link);
    }
    response
}

/// The web client's own path without its slash (`/demo`): on to `/demo/`, query kept. A directory's redirect from the
/// files below it (to its slash) keeps the path too, as one on this origin: over HTTP/2 the files' service names the
/// request's scheme and host in it, before a path that has lost `/demo`.
async fn to_slash(at: String, request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let original = request.extensions().get::<axum::extract::OriginalUri>().map(|o| o.0.clone());
    if let Some(uri) = original.filter(|uri| uri.path() == at) {
        let query = uri.query().map(|q| format!("?{q}")).unwrap_or_default();
        return axum::response::Redirect::permanent(&format!("{at}/{query}")).into_response();
    }
    let mut response = next.run(request).await;
    let location =
        response.headers().get(header::LOCATION).and_then(|l| l.to_str().ok()?.parse::<axum::http::Uri>().ok());
    if let Some(prefixed) = location.as_ref().and_then(|l| l.path_and_query()).map(|p| format!("{at}{p}"))
        && let Ok(value) = HeaderValue::from_str(&prefixed)
    {
        response.headers_mut().insert(header::LOCATION, value);
    }
    response
}

/// A refusal as the administrator's page takes it, so a handler may answer one with `?` (and any other answer, a
/// refusal of its own included, as `Ok`).
impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        match self {
            Refusal::Unauthenticated => error(StatusCode::UNAUTHORIZED, Code::LogIn, "log in first"),
            Refusal::Forbidden => error(StatusCode::FORBIDDEN, Code::Forbidden, "forbidden"),
            // Its own refusal, naming the admin's address, so the page can send the person there rather than say that
            // their password is wrong.
            Refusal::WrongOrigin(origin) => {
                let why = format!("easi.run is set up for {origin}: open it there");
                coded(StatusCode::FORBIDDEN, Coded::new(Code::WrongOrigin, why).with("origin", origin))
            }
            Refusal::BadRequest(coded_why) => coded(StatusCode::BAD_REQUEST, coded_why),
            Refusal::TooManyAttempts => {
                error(StatusCode::TOO_MANY_REQUESTS, Code::TooManyAttempts, "too many attempts; wait")
            }
            Refusal::Again => {
                error(StatusCode::UNAUTHORIZED, Code::LoginAgain, "that took too long; enter your password again")
            }
            // Not a 401: the login is fine, and the page must not take it for one that lapsed.
            Refusal::WrongPassword => {
                error(StatusCode::FORBIDDEN, Code::WrongPassword, "that is not your current password")
            }
            Refusal::Failed(why) => coded(StatusCode::INTERNAL_SERVER_ERROR, why),
        }
    }
}

/// A refusal or failure as JSON, `{"code", "error"}` (see `coded`): the one shape the administrator's page and the
/// agent API share.
pub(crate) fn error(status: StatusCode, code: Code, why: impl ToString) -> Response {
    coded(status, Coded::new(code, why.to_string()))
}

/// A refusal or failure with the values its message needs, as JSON: `{"code", "error", ...fields}`.
pub(crate) fn coded(status: StatusCode, coded: Coded) -> Response {
    (status, Json(coded.json())).into_response()
}

/// An agent call refused because the session's agent is busy (see `agent::MAX_CALLS`): 503, try again shortly.
pub fn busy() -> Response {
    let mut response = error(
        StatusCode::SERVICE_UNAVAILABLE,
        Code::AgentBusy,
        "this session's agent is busy with other calls; try again shortly",
    );
    response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("1"));
    response
}

/// Runs `work` as its own task: a client that disconnects mid-way cannot cancel it half done (a place left reserved,
/// a session started but never listed, an agent left blocked or dead).
pub(crate) async fn detached(work: impl Future<Output = Response> + Send + 'static) -> Response {
    tokio::spawn(work)
        .await
        .unwrap_or_else(|_| error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerFailed, "the request failed"))
}

/// A live login (with the exact origin and CSRF token on a state change), checked before the request's body is read,
/// and its CSRF token. The cookie routes open to demo visitors take it and reach sessions through `App::session_for`.
struct Login(LoginKey, String);

impl axum::extract::FromRequestParts<Shared> for Login {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, app: &Shared) -> Result<Self, Response> {
        let checked = app.auth.lock().unwrap().check(&parts.method, &parts.headers, &app.config.origin);
        checked.map(|(key, csrf)| Login(key, csrf)).map_err(Refusal::into_response)
    }
}

/// The administrator: a [`Login`] outside the demo. Every route that administers the installation takes it, so none
/// can leave out the demo's refusal: each one reaches every session, which a demo visitor must not.
pub(crate) struct Administrator(LoginKey);

/// A request that changed something tells the pages that follow the lists (see `updates`): any but a read, or an agent's
/// tool call, which changes no list and comes often.
async fn tell_lists(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = request.uri().path();
    let changes = request.method() != Method::GET
        && path.starts_with("/api/")
        && !path.ends_with("/agent")
        && !path.contains("/tools/");
    let response = next.run(request).await;
    if changes && response.status().is_success() {
        app::list_changed();
    }
    response
}

impl axum::extract::FromRequestParts<Shared> for Administrator {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut axum::http::request::Parts, app: &Shared) -> Result<Self, Response> {
        let Login(login, _) = Login::from_request_parts(parts, app).await?;
        if app.config.demo.is_some() {
            return Err(not_in_the_demo());
        }
        Ok(Administrator(login))
    }
}

async fn status(State(app): State<Shared>) -> Response {
    let demo = app.config.demo.as_ref();
    let demo =
        demo.map(|d| json!({"sites": d.site_names(), "seconds": d.seconds, "embedders": app.config.frame_ancestors}));
    let auth = app.auth.lock().unwrap();
    // Whether the login screen offers a passkey: one is added, and this address can have them.
    Json(json!({"enrolled": auth.enrolled(), "passkey": auth.passkey_sign_in(), "demo": demo})).into_response()
}

/// A request that carries only the password: the first one's, or the one a change or an unlock is checked by.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordBody {
    password: String,
}

/// The first password, while none is set (see `Auth::check_enrollment`): from the exact origin, like every change.
async fn enroll(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    auth::require_origin(&headers, &app.config.origin)?;
    app.auth.lock().unwrap().check_enrollment(&body.password)?;
    let password = body.password;
    let salt = app.auth.lock().unwrap().salt();
    // The hash, and the profiles' KEK the password derives (see `keys`).
    let hashed = tokio::task::spawn_blocking(move || {
        Auth::hash_password(&password).map(|hash| (hash, salt.map(|salt| keys::derive(&password, &salt))))
    });
    let (hash, unlock) = match hashed.await {
        Ok(hashed) => hashed?,
        Err(e) => return Ok(error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerFailed, e)),
    };
    // Setting the password logs in too, exactly as a login does.
    let (cookie, csrf) = app.auth.lock().unwrap().complete_enrollment(hash, unlock)?;
    Ok(logged_in(&app, &headers, &cookie, csrf))
}

/// A login's answer: its cookie, and the CSRF token every state change it makes must echo.
/// A login's answer. The new cookie takes the place of the one this browser sent, so that login ends here: nothing could
/// sign it out afterward, and its streams would go on after a sign-out.
fn logged_in(app: &App, headers: &HeaderMap, cookie: &str, csrf: String) -> Response {
    if let Some(replaced) = auth::login_of(headers) {
        app.auth.lock().unwrap().logout(replaced);
        app.end_login(replaced, crate::app::ENDED);
    }
    ([(header::SET_COOKIE, auth::set_cookie(cookie))], Json(json!({"csrf": csrf}))).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LoginBody {
    /// Absent in the demo, which has none.
    #[serde(default)]
    password: String,
    /// The demo a visitor picked (the demo only).
    #[serde(default)]
    demo: Option<String>,
    /// The language the visitor's page speaks, one of i18n/locales.ts's (the demo only): their browser speaks it too.
    #[serde(default)]
    locale: Option<String>,
    /// A start the page made on its own (the next visit after time ran out): it waits for a visit this client has open
    /// elsewhere to end, rather than closing it as a visitor's own start does.
    #[serde(default)]
    wait: bool,
}

async fn login(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<LoginBody>,
) -> Result<Response, Refusal> {
    auth::require_origin(&headers, &app.config.origin)?;
    if app.config.demo.is_some() {
        return Ok(detached(demo_login(app.clone(), headers, body)).await);
    }
    let hash = app.auth.lock().unwrap().begin_login()?;
    // The check and its bookkeeping run together on a blocking thread, which finishes even if this request is
    // dropped, so a check in progress is always counted back. A right password also derives the profiles' KEK.
    let password = body.password;
    let salt = app.auth.lock().unwrap().salt();
    let shared = app.clone();
    let result = tokio::task::spawn_blocking(move || {
        let matched = Auth::verify_password(&hash, &password);
        let unlock = matched.then_some(salt).flatten().map(|salt| keys::derive(&password, &salt));
        shared.auth.lock().unwrap().finish_login(matched, unlock)
    })
    .await
    .unwrap_or(Err(Refusal::Unauthenticated));
    Ok(match result? {
        Opened::Login(cookie, csrf) => logged_in(&app, &headers, &cookie, csrf),
        // No cookie yet: the pending step's token alone, which only answering it turns into a login.
        Opened::SecondStep(step, methods) => {
            secret_answer(json!({"second_step": {"step": step, "app": methods.app, "passkey": methods.passkey}}))
        }
    })
}

/// Begins a passkey sign-in, which needs no password: a passkey is two factors on its own.
async fn begin_passkey_sign_in(State(app): State<Shared>, headers: HeaderMap) -> Result<Response, Refusal> {
    auth::require_origin(&headers, &app.config.origin)?;
    if app.config.demo.is_some() {
        return Ok(not_in_the_demo());
    }
    let (ceremony, options) = app.auth.lock().unwrap().begin_passkey_sign_in()?;
    Ok(Json(json!({"ceremony": ceremony, "options": options})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasskeySignIn {
    ceremony: String,
    credential: webauthn_rs::prelude::PublicKeyCredential,
}

async fn finish_passkey_sign_in(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<PasskeySignIn>,
) -> Result<Response, Refusal> {
    auth::require_origin(&headers, &app.config.origin)?;
    if app.config.demo.is_some() {
        return Ok(not_in_the_demo());
    }
    let (cookie, csrf) = app.auth.lock().unwrap().finish_passkey_sign_in(&body.ceremony, &body.credential)?;
    Ok(logged_in(&app, &headers, &cookie, csrf))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CodeBody {
    step: String,
    code: String,
}

/// The second step after the password: a code from the authenticator app, or a recovery code, for the pending step
/// the password opened.
async fn login_code(
    State(app): State<Shared>,
    headers: HeaderMap,
    Json(body): Json<CodeBody>,
) -> Result<Response, Refusal> {
    auth::require_origin(&headers, &app.config.origin)?;
    if app.config.demo.is_some() {
        return Ok(not_in_the_demo());
    }
    let (cookie, csrf) = app.auth.lock().unwrap().sign_in_with_code(&body.step, &body.code)?;
    Ok(logged_in(&app, &headers, &cookie, csrf))
}

/// A demo visitor's login, without a password. A visitor whose login is still live gets their visit back, once it has
/// started, unless its browser speaks another language than the one asked for; anyone else reserves their client's
/// place (see `demo`) and gets a login at once, answered `opening`, while a session at the first demo, or the one asked
/// for, starts for that login, owned by it until the deadline. The page then asks again with that login, and waits.
async fn demo_login(app: Shared, headers: HeaderMap, body: LoginBody) -> Response {
    let Some(demo) = app.config.demo.as_ref() else { return not_in_the_demo() };
    let languages = match body.locale.as_deref().map(crate::demo::languages) {
        Some(None) => return error(StatusCode::BAD_REQUEST, Code::BadRequest, "the demo does not speak that language"),
        languages => languages.flatten(),
    };
    // Checked into a local first: a guard in the condition would hold the auth lock across `demo::resumed`, which takes
    // the visits lock (see [`App`] for the lock order).
    let live = app.auth.lock().unwrap().check(&Method::GET, &headers, &app.config.origin);
    let mut replacing = None;
    if let Ok((login, csrf)) = live {
        // A start under way for this login finishes first: the page that asked for it, or the same one reloaded.
        let waited = crate::demo::started(&app, login).await;
        if let Ok(Some(crate::demo::Opened::Failed(refused))) = waited {
            return refused.response();
        }
        // Logged out meanwhile: the visit ended with the login, and this page starts none.
        if !app.auth.lock().unwrap().is_live(&login) {
            return Refusal::Unauthenticated.into_response();
        }
        if let Err(refused) = waited {
            return refused_start(refused);
        }
        if let Some(info) = crate::demo::resumed(&app, login, languages.as_deref()) {
            return Json(json!({"csrf": csrf, "demo": info})).into_response();
        }
        // A visit whose browser speaks another language is not given back (the page framing it switched languages,
        // say): the takeover below closes that very visit, from whatever address it started, and one in this starts.
        replacing = crate::demo::active_session(&app, login).map(|_| login);
    }
    let name = body.demo.or_else(|| demo.sites.first().map(|(name, _)| name.clone())).unwrap_or_default();
    let Some(url) = demo.start_url(&name).map(str::to_owned) else {
        return error(StatusCode::BAD_REQUEST, Code::DemoUnknown, "pick one of the demos");
    };
    // Cloudflare's tunnel sets this at its edge, and the demo admin is reachable only through the tunnel.
    let address = headers.get("cf-connecting-ip").and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let Some(client) = address.map(crate::demo::Client::of) else {
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, "no client address");
    };
    // This client's visit is open in another browser, or this login's in another language: it is closed (its browser
    // deleted) and this one starts once it is gone, in the place it keeps meanwhile. A start this client may not make
    // now is refused, leaving that visit as it is. A start the page made on its own never closes another browser's
    // visit: it waits for the place.
    let taken = if body.wait && replacing.is_none() { Ok(None) } else { app.demo_visits.take_over(client, replacing) };
    let taken = match taken {
        Ok(Some(taken)) => Some(taken),
        Ok(None) => {
            if let Err(refused) = app.demo_visits.reserve(client, app.config.max_sessions) {
                return refused_start(refused);
            }
            None
        }
        Err(refused) => return refused_start(refused),
    };
    let (cookie, csrf) = app.auth.lock().unwrap().open_login();
    let login = auth::key_of(&cookie);
    let start = Start {
        id: session_id(),
        url,
        devtools: false,
        cdp: false,
        egress: None,
        kiosk: false,
        lane: None,
        owner: app::Owner::Visitor(login),
        agent: false,
        features: app::Features::default(),
        profile: None,
        size: None,
        languages,
        fps: service::Fps::default(),
        resumed: None,
        allowed: Vec::new(),
    };
    // The visit starts on its own, whatever becomes of this request: the login goes back at once, so a page that is
    // reloaded or closed meanwhile never leaves a browser nobody can reach; the same page, reloaded, waits for it.
    start_visit(&app, client, login, taken, start, name, Duration::from_secs(demo.seconds));
    ([(header::SET_COOKIE, auth::set_cookie(&cookie))], Json(json!({"csrf": csrf, "demo": null, "opening": true})))
        .into_response()
}

/// Starts the visit of `login` at demo `name` in the background, once the visit it takes over (if any) is closed, and
/// says how it went to the pages of that login waiting on it (see `demo::started`).
fn start_visit(
    app: &Shared,
    client: crate::demo::Client,
    login: LoginKey,
    taken: Option<(LoginKey, crate::demo::Gone)>,
    start: Start,
    name: String,
    seconds: Duration,
) {
    let (app, opened) = (app.clone(), crate::demo::opening(app, login));
    tokio::spawn(async move {
        if let Some((old, gone)) = taken {
            crate::demo::close_taken_over(&app, old, gone).await;
        }
        let (id, languages) = (start.id.clone(), start.languages.clone());
        // The visit's time counts from here, so its session is never older than the visit, whatever the start took.
        let deadline = std::time::Instant::now() + seconds;
        let outcome = match service::start(&app, start).await {
            Ok(session) => {
                crate::demo::activate(&app, client, login, session.id.clone(), name, languages, deadline);
                // A visitor who logged out while their browser opened found no visit to end: it ends now. Checked
                // after the visit is in, so a logout from then on finds it.
                if !app.auth.lock().unwrap().is_live(&login) {
                    crate::demo::end(&app, login, crate::app::ENDED).await;
                }
                crate::demo::Opened::Started
            }
            Err(refused) => {
                // The place is given back once whatever the failed start left behind is confirmed gone; the login
                // lives on until its page learns of the failure (see `demo::opened`).
                crate::demo::failed_start(&app, client, id);
                crate::demo::Opened::Failed(refused)
            }
        };
        crate::demo::opened(&app, login, &opened, outcome).await;
    });
}

/// Why a demo visit cannot start now, and when to ask again.
fn refused_start(refused: crate::demo::Refused) -> Response {
    use crate::demo::Refused;
    let (status, code, why, wait) = match refused {
        Refused::Opening(w) => (StatusCode::CONFLICT, Code::DemoOpening, "the demo is opening", w),
        Refused::Full(w) => (StatusCode::CONFLICT, Code::DemoFull, "every demo browser is in use", w),
        Refused::Yours(w) => {
            (StatusCode::TOO_MANY_REQUESTS, Code::DemoYours, "this address already has a demo open", w)
        }
        Refused::TooOften(w) => (StatusCode::TOO_MANY_REQUESTS, Code::DemoOften, "too many demos from this address", w),
    };
    (status, [(header::RETRY_AFTER, wait.to_string())], Json(Coded::new(code, why).with("retry_after", wait).json()))
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchBody {
    demo: String,
    /// The viewer asking (its token): it must hold control.
    viewer: String,
}

async fn demo_switch(State(app): State<Shared>, Login(login, _): Login, Json(body): Json<SwitchBody>) -> Response {
    detached(switch_demo(app.clone(), login, body.demo, body.viewer)).await
}

/// A demo visitor's switch to another demo: the browser opens that demo's start page in place of its pages, in the
/// same session and visit (the deadline stays). A failure leaves the visit as it was.
async fn switch_demo(app: Shared, login: auth::LoginKey, name: String, viewer: String) -> Response {
    let Some(demo) = app.config.demo.as_ref() else { return not_in_the_demo() };
    let Some(url) = demo.start_url(&name).map(str::to_owned) else {
        return error(StatusCode::BAD_REQUEST, Code::DemoUnknown, "pick one of the demos");
    };
    let switch = match crate::demo::begin_switch(&app, login) {
        Ok(switch) => switch,
        Err(None) => return error(StatusCode::GONE, Code::DemoTurnOver, "your turn is over"),
        Err(Some(())) => {
            return error(StatusCode::TOO_MANY_REQUESTS, Code::DemoSwitching, "a switch is already on its way");
        }
    };
    // Switches of one visit go one after another (each is a page opening, quick); the visit's end waits for them.
    let life = switch.life.clone();
    let _life = life.lock().await;
    let number = switch.number;
    let Some(session) = crate::demo::active_session(&app, login).and_then(|id| app.session(&id)) else {
        return error(StatusCode::GONE, Code::DemoTurnOver, "your turn is over");
    };
    // Only the viewer asking, and only while it holds control: another tab of the same visitor, watching, cannot
    // change the page under the one driving.
    let (lease_epoch, to_viewer) = {
        let state = session.state.lock().unwrap();
        let asking = Session::viewer_by_token(&state, login, &viewer);
        match asking.filter(|v| state.holder == Some(*v)).and_then(|v| state.viewers.get(&v)) {
            Some(entry) => (state.lease_epoch, entry.tx.clone()),
            None => {
                return error(
                    StatusCode::CONFLICT,
                    Code::DemoSwitchNeedsTurn,
                    "switching needs your turn at the screen",
                );
            }
        }
    };
    let (opened, mut answer) = tokio::sync::oneshot::channel();
    let asked = async {
        to_viewer.send(app::ToViewer::Open { lease_epoch, url, opened }).await.map_err(|_| ())?;
        (&mut answer).await.map_err(|_| ())
    };
    match tokio::time::timeout(OPEN_DEADLINE, asked).await {
        Ok(Ok(true)) => {}
        Ok(_) => return error(StatusCode::BAD_GATEWAY, Code::DemoNotOpened, "the demo did not open; try again"),
        Err(_) => {
            // Late, not refused: if the browser still opens it, the visit follows the page it shows.
            let late = app.clone();
            tokio::spawn(async move {
                if let Ok(Ok(true)) = tokio::time::timeout(OPEN_LATE, answer).await {
                    crate::demo::set_site(&late, login, name, number);
                }
            });
            return error(StatusCode::BAD_GATEWAY, Code::DemoNotOpened, "the demo did not open in time; try again");
        }
    }
    if !crate::demo::set_site(&app, login, name, number) {
        return error(StatusCode::GONE, Code::DemoTurnOver, "your turn is over");
    }
    tracing::info!(session = %session.id, "demo switched in place");
    Json(json!({"demo": crate::demo::info(&app, login)})).into_response()
}

/// How long the browser has to open a demo's page.
const OPEN_DEADLINE: Duration = Duration::from_secs(10);
/// How long a page opening that missed the deadline is still followed.
const OPEN_LATE: Duration = Duration::from_secs(30);

async fn logout(State(app): State<Shared>, Login(key, _): Login) -> Response {
    app.auth.lock().unwrap().logout(key);
    app.end_login(key, crate::app::ENDED);
    if app.config.demo.is_some() {
        let app = app.clone();
        tokio::spawn(async move { crate::demo::end(&app, key, crate::app::ENDED).await });
    }
    ([(header::SET_COOKIE, auth::clear_cookie())], Json(json!({"ok": true}))).into_response()
}

async fn me(State(app): State<Shared>, Login(login, csrf): Login) -> Response {
    let demo = app.config.demo.as_ref();
    let demo =
        demo.map(|d| json!({"sites": d.site_names(), "seconds": d.seconds, "visit": crate::demo::info(&app, login)}));
    // The release this installation runs, for the administrator only (never on the open status).
    let release = app.config.release.as_ref().filter(|_| app.config.demo.is_none());
    // What a new session's rates may be, and are when its start leaves them out (see `service::Fps`).
    let (most, idle_most) = (app.config.max_fps, app.config.max_idle_fps);
    let (idle, watch) = service::Fps::default().within(most, idle_most).unwrap_or_default();
    let (cdp_idle, cdp_watch) = service::Fps::default().started(true, most, idle_most).unwrap_or_default();
    let fps = json!({
        "min": app::FPS_LIMITS.start(), "max": most, "idle_max": idle_most, "idle": idle, "watch": watch,
        "cdp": {"idle": cdp_idle, "watch": cdp_watch},
    });
    Json(json!({"csrf": csrf, "demo": demo, "release": release, "fps": fps})).into_response()
}

#[derive(Deserialize)]
struct SessionList {
    watch: Option<display_protocol::session::SessionId>,
}

async fn list_sessions(
    State(app): State<Shared>,
    Login(login, _): Login,
    Query(query): Query<SessionList>,
) -> Response {
    let who = app.principal(login);
    let watch = query.watch.map(|id| id.to_string());
    // A viewer opened directly from a watch link may be the first page after password sign-in.
    let waiting =
        |id: &str| who == app::Owner::Admin && matches!(app.resumes.was(id), Some(crate::resume::Was::Waiting));
    if watch.as_deref().is_some_and(waiting) {
        service::open_archives(&app).await;
    }
    // Read the pending state first: a session that finishes starting before the listing is read is in the listing.
    let watch_waiting = watch.as_deref().is_some_and(waiting);
    let sessions: Vec<Value> = service::sessions_of(&app, who).iter().map(|s| describe(s)).collect();
    let mut response = json!({"sessions": sessions});
    if watch_waiting {
        response["watch_waiting"] = json!(if app.replays.unlocked() { "starting" } else { "password" });
    }
    if watch.is_some() { unstored(StatusCode::OK, response) } else { Json(response).into_response() }
}

/// An answer no cache keeps: an egress's, or one that holds a secret (see [`secret_answer`]).
fn unstored(status: StatusCode, body: Value) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Json(body)).into_response()
}

fn egress_refused(refused: crate::egresses::Refused) -> Response {
    let (status, body) = refused.answer();
    unstored(status, body)
}

/// A check that did not run: 503 with `Retry-After` while other checks are under way, else 502.
fn unchecked(unchecked: crate::egresses::Unchecked) -> Response {
    let (status, why) = unchecked.answer();
    let mut response = unstored(status, why.json());
    if status == StatusCode::SERVICE_UNAVAILABLE {
        response.headers_mut().insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    }
    response
}

/// A check that failed, refusing a save: 422, `{"code", "error", "detail"}` (see `egresses::failed`).
fn failed_check(reason: CheckReason, detail: &str) -> Response {
    unstored(StatusCode::UNPROCESSABLE_ENTITY, crate::egresses::failed(reason, detail).json())
}

/// The egresses (see `egresses`), never a credential: never in the demo.
async fn list_egresses(State(app): State<Shared>, _: Administrator) -> Response {
    let egresses = app.egresses.lock().unwrap().list();
    unstored(StatusCode::OK, json!({"egresses": egresses, "max": crate::egresses::MAX_EGRESSES}))
}

/// The time zones and languages the page offers first when the administrator overrides an egress's.
async fn egress_options(_: Administrator) -> Response {
    let languages: Vec<Value> =
        locale::COMMON_LANGUAGES.iter().map(|(tag, name)| json!({"tag": tag, "name": name})).collect();
    Json(json!({"timezones": locale::COMMON_TIMEZONES, "languages": languages})).into_response()
}

/// A field that, when present, must be a value: `null` is refused rather than taken as absent.
fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewEgress {
    name: String,
    /// The full proxy URL, credentials included.
    proxy: String,
    /// Where its browsers say they are; what its country suggests when left out.
    #[serde(default, deserialize_with = "present")]
    timezone: Option<String>,
    #[serde(default, deserialize_with = "present")]
    languages: Option<Vec<String>>,
}

/// Checks `upstream` as a session would use it, its placeholder filled with a fresh session-like id.
async fn checked(app: &App, upstream: &egress::Upstream) -> Result<CheckOutcome, crate::egresses::Unchecked> {
    // Never fails: every proxy taken was checked with a session's id in it.
    let filled = upstream
        .for_session(&service::session_id())
        .map_err(|why| crate::egresses::Unchecked::Failed(why.to_owned()))?;
    crate::egresses::check(&app.controller, &filled).await
}

/// Takes `proxy` as an egress would and checks it, then the locale given or, for what is not, the one the country it
/// found suggests: the proxy as checked, the locale and the check's latency, or the answer refusing it.
async fn checked_proxy(
    app: &App,
    proxy: &str,
    timezone: Option<String>,
    languages: Option<Vec<String>>,
) -> Result<(crate::egresses::Checked, Locale, u64), Box<Response>> {
    let refused = |refused| Box::new(egress_refused(refused));
    let upstream = crate::egresses::proxy(proxy).map_err(refused)?;
    let began = std::time::Instant::now();
    let (latency_ms, country) = match checked(app, &upstream).await {
        Ok(CheckOutcome::Passed { latency_ms, exit }) => (latency_ms, exit.country),
        Ok(CheckOutcome::Failed { reason, detail }) => return Err(Box::new(failed_check(reason, &detail))),
        Err(why) => return Err(Box::new(unchecked(why))),
    };
    let locale = crate::egresses::locale_for(timezone, languages, &country).map_err(refused)?;
    Ok((crate::egresses::Checked { upstream, country, began }, locale, latency_ms))
}

/// Adds an egress: its proxy is checked first, and the egress saved only if the check passed, with the country it
/// found and, unless given, the time zone and languages that country suggests. The listing, with the check's latency.
async fn create_egress(State(app): State<Shared>, _: Administrator, Json(body): Json<NewEgress>) -> Response {
    detached(async move {
        let admitted = app.egresses.lock().unwrap().admits(&body.name);
        if let Err(refused) = admitted {
            return egress_refused(refused);
        }
        let proxy = checked_proxy(&app, &body.proxy, body.timezone, body.languages).await;
        let (checked, locale, latency_ms) = match proxy {
            Ok(checked) => checked,
            Err(refused) => return *refused,
        };
        let created = app.egresses.lock().unwrap().create(&body.name, checked, locale);
        match created {
            Ok(mut listed) => {
                tracing::info!(egress = listed["id"].as_str().unwrap_or_default(), "egress added");
                listed["latency_ms"] = json!(latency_ms);
                unstored(StatusCode::OK, listed)
            }
            Err(refused) => egress_refused(refused),
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EgressChange {
    #[serde(default, deserialize_with = "present")]
    name: Option<String>,
    /// A new proxy URL, which replaces the address and credentials whole once it passed its check.
    #[serde(default, deserialize_with = "present")]
    proxy: Option<String>,
    #[serde(default, deserialize_with = "present")]
    timezone: Option<String>,
    #[serde(default, deserialize_with = "present")]
    languages: Option<Vec<String>>,
}

/// Changes an egress. A new proxy is checked first and replaces the old one only if it passed, with the country it
/// found and, unless given, the time zone and languages that country suggests; sessions already started keep theirs.
async fn update_egress(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    Json(body): Json<EgressChange>,
) -> Response {
    detached(async move {
        if app.egresses.lock().unwrap().get(&id).is_none() {
            return egress_refused(crate::egresses::Refused::NoSuch);
        }
        let (timezone, languages) = (body.timezone, body.languages);
        let mut change = crate::egresses::Change { name: body.name, ..Default::default() };
        let mut latency = None;
        if let Some(text) = body.proxy {
            // What is not given follows the new country.
            let (checked, locale, latency_ms) = match checked_proxy(&app, &text, timezone, languages).await {
                Ok(checked) => checked,
                Err(refused) => return *refused,
            };
            (change.timezone, change.languages) = (Some(locale.timezone), Some(locale.languages));
            change.upstream = Some(checked);
            latency = Some(latency_ms);
        } else {
            // Merged into the egress as it is when the change applies, under its lock.
            (change.timezone, change.languages) = (timezone, languages);
        }
        let updated = app.egresses.lock().unwrap().update(&id, change);
        match updated {
            Ok(mut listed) => {
                if let Some(latency_ms) = latency {
                    listed["latency_ms"] = json!(latency_ms);
                }
                unstored(StatusCode::OK, listed)
            }
            Err(refused) => egress_refused(refused),
        }
    })
    .await
}

/// Deletes an egress, unless a session holds it (409, naming the sessions).
async fn delete_egress(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let deleted = app.egresses.lock().unwrap().delete(&id);
    match deleted {
        Ok(()) => {
            tracing::info!(egress = %id, "egress deleted");
            unstored(StatusCode::OK, json!({"ok": true}))
        }
        Err(refused) => egress_refused(refused),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Draft {
    proxy: String,
}

/// Checks a proxy that is not saved: what the check found, which saves nothing.
async fn check_draft(State(app): State<Shared>, _: Administrator, Json(body): Json<Draft>) -> Response {
    let upstream = match crate::egresses::proxy(&body.proxy) {
        Ok(upstream) => upstream,
        Err(refused) => return egress_refused(refused),
    };
    detached(async move {
        match checked(&app, &upstream).await {
            Ok(found) => unstored(StatusCode::OK, crate::egresses::answer(&found)),
            Err(why) => unchecked(why),
        }
    })
    .await
}

/// Checks a saved egress as a session would use it: what the check found, which a session's start may reuse (see
/// `egresses`) and whose country the egress keeps.
async fn check_egress(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let Some(egress) = app.egresses.lock().unwrap().get(&id) else {
        return egress_refused(crate::egresses::Refused::NoSuch);
    };
    detached(async move {
        let began = std::time::Instant::now();
        match checked(&app, &egress.upstream).await {
            Ok(found) => {
                app.egresses.lock().unwrap().record(&egress, began, &found);
                unstored(StatusCode::OK, crate::egresses::answer(&found))
            }
            Err(why) => unchecked(why),
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    url: String,
    #[serde(default)]
    devtools: bool,
    /// Its Chrome's DevTools on the server's loopback (see `service::Start`).
    #[serde(default)]
    cdp: bool,
    /// The id of an egress (see `egresses`); none leaves directly.
    #[serde(default)]
    egress: Option<String>,
    /// Kiosk mode, which the controller accepts only in the bench profile.
    #[serde(default)]
    kiosk: bool,
    /// A benchmark CPU lane, which the controller accepts only in the bench profile.
    #[serde(default)]
    lane: Option<u8>,
    /// That a program started it for its agent: a person who opens it watches until they take over, as in a session an
    /// agent's token started.
    #[serde(default)]
    agent: bool,
    /// What its viewers may do; everything when left out.
    #[serde(default)]
    features: app::Features,
    /// The id of a saved profile to start from (see `profiles`).
    #[serde(default)]
    profile: Option<String>,
    /// Its screen's width and height, both or neither: the window that will watch it asks for its own.
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    /// The frames a second its screen refreshes at while nobody watches, and the most its viewers are sent (see
    /// `service::Fps`).
    #[serde(default)]
    idle_fps: Option<u32>,
    #[serde(default)]
    max_fps: Option<u32>,
    /// The agent tokens, by id, and the local MCP clients (`local`) that may reach it besides the administrator, for
    /// this run alone: a saved session's own list is its profile's (`PUT /api/profiles/{id}`).
    /// Present (even `null` or empty) only for a temporary session: a saved one's agents are its own list.
    #[serde(default, deserialize_with = "present")]
    agents: Option<Option<Vec<String>>>,
}

/// The agents a session's start names, as owners: only tokens that are live, and `local`, each once.
fn agents_of(app: &App, named: &[String]) -> Result<Vec<app::Owner>, Response> {
    let tokens = app.tokens.lock().unwrap();
    let mut owners = Vec::new();
    for entry in named {
        let owner = match entry.as_str() {
            "local" => app::Owner::Local,
            id => match crate::tokens::parse_id(id).filter(|id| tokens.is_live(*id)) {
                Some(id) => app::Owner::Token(id),
                None => return Err(error(StatusCode::BAD_REQUEST, Code::NoToken, "no such token")),
            },
        };
        if !owners.contains(&owner) {
            owners.push(owner);
        }
    }
    Ok(owners)
}

/// The network simulator's ranges.
const MAX_LATENCY_MS: u32 = 2000;
const MAX_LOSS_PERCENT: f32 = 50.0;
const MAX_BANDWIDTH_KBPS: u32 = 1_000_000;

async fn create_session(State(app): State<Shared>, _: Administrator, Json(body): Json<Create>) -> Response {
    detached(create(app, body)).await
}

async fn create(app: Shared, body: Create) -> Response {
    let url = match service::target(&body.url) {
        Ok(url) => url,
        Err(why) => return coded(StatusCode::BAD_REQUEST, why),
    };
    let size = match (body.width, body.height) {
        (None, None) => None,
        (Some(w), Some(h)) if display_protocol::frame::output_size_ok(w, h) => Some((w, h)),
        _ => {
            let rule = display_protocol::frame::OUTPUT_SIZE_RULE;
            return error(StatusCode::BAD_REQUEST, Code::BadSize, format!("width and height go together, {rule}"));
        }
    };
    // A saved session's agents are its profile's alone (`PUT /api/profiles/{id}`), so taking one off it withdraws its
    // reach to every run; a run's own list is a temporary session's.
    if body.profile.is_some() && body.agents.is_some() {
        let why = "a saved session's agents are the ones it allows: set them on it, not on its run";
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, why);
    }
    let allowed = match agents_of(&app, body.agents.flatten().as_deref().unwrap_or_default()) {
        Ok(allowed) => allowed,
        Err(refused) => return refused,
    };
    let egress = body.egress.map(service::EgressChoice::Id);
    let start = Start {
        id: session_id(),
        url,
        devtools: body.devtools,
        cdp: body.cdp,
        egress,
        kiosk: body.kiosk,
        lane: body.lane,
        owner: app::Owner::Admin,
        agent: body.agent,
        features: body.features,
        profile: body.profile,
        size,
        languages: None,
        fps: service::Fps { idle: body.idle_fps, max: body.max_fps },
        resumed: None,
        allowed,
    };
    match service::start(&app, start).await {
        Ok(session) => Json(describe(&session)).into_response(),
        Err(refused) => refused.response(),
    }
}

/// A session that is not there, or not the caller's.
pub(crate) fn no_session() -> Response {
    error(StatusCode::NOT_FOUND, Code::NoSession, "no such session")
}

/// The same for `who` naming `id`, unless a session that ran under it was kept as the admin was stopped: then what
/// became of it (see `App::gone`).
pub(crate) fn no_session_of(app: &App, who: app::Owner, id: &str) -> Response {
    match app.gone(who, id) {
        Some(why) => coded(StatusCode::CONFLICT, why),
        None => no_session(),
    }
}

/// What the demo refuses: everything that administers the installation.
pub(crate) fn not_in_the_demo() -> Response {
    error(StatusCode::FORBIDDEN, Code::NotInDemo, "not available in the demo")
}

/// Stops a session by id: never in the demo, where a visitor's session ends with their turn or their logout.
async fn stop_session(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let Some(session) = app.session(&id) else { return no_session() };
    stopped(app, session).await
}

/// Stops `session` as its own task (see [`detached`]): `{"ok": true}`, or 502 with why it could not be stopped.
pub(crate) async fn stopped(app: Shared, session: Arc<Session>) -> Response {
    detached(async move {
        match stop(&app, &session).await {
            Ok(()) => Json(json!({"ok": true})).into_response(),
            Err(why) => error(StatusCode::BAD_GATEWAY, Code::StopFailed, why),
        }
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewerRef {
    viewer: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TakeBody {
    viewer: String,
    /// Take control only from the agent, never from another viewer (a demo visitor's automatic takeover, which must
    /// not steal it back from their other tab).
    #[serde(default)]
    if_free: bool,
}

async fn take_control(
    State(app): State<Shared>,
    Login(login, _): Login,
    Path(id): Path<String>,
    Json(body): Json<TakeBody>,
) -> Response {
    detached(take(app, login, id, body)).await
}

async fn take(app: Shared, login: LoginKey, id: String, body: TakeBody) -> Response {
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let _serial = session.control.lock().await;
    let viewer = {
        let state = session.state.lock().unwrap();
        if state.failed.is_some() {
            return error(StatusCode::CONFLICT, Code::SessionFailed, "the session was stopped after a failure");
        }
        // Only takeovers change the holder to a viewer, and they are serial: free here stays free until the grant.
        if body.if_free && state.holder.is_some() {
            return error(StatusCode::CONFLICT, Code::ControlHeld, "another viewer holds control");
        }
        match Session::viewer_by_token(&state, login, &body.viewer) {
            Some(viewer) => viewer,
            None => return error(StatusCode::NOT_FOUND, Code::NoViewer, "no such viewer"),
        }
    };
    match session.agent.quiesce().await {
        Ok(agent::Quiescence::Idle) => {}
        Ok(agent::Quiescence::Terminated) => session.state.lock().unwrap().agent_terminated = true,
        Err(why) => {
            tracing::error!(session = %id, %why, "no proof the agent stopped; stopping the session");
            session.state.lock().unwrap().failed = Some(Coded::new(Code::ServerFailed, why.clone()));
            let _ = stop(&app, &session).await;
            let why = format!("the session was stopped after a failure: {why}");
            return error(StatusCode::CONFLICT, Code::SessionFailed, why);
        }
    }
    let granted = {
        let mut state = session.state.lock().unwrap();
        // The login may have ended (a demo visitor's visit) while the agent was being stopped; checked under the
        // state lock, which a logout's stream closing also takes.
        let live = app.auth.lock().unwrap().is_live(&login);
        // A stop marks the session ended under this lock before it revokes the lease: no grant comes after it.
        let open = live && state.viewers.contains_key(&viewer) && !*session.ended.borrow();
        if !open {
            None
        } else {
            let epoch = Session::set_holder(&mut state, Some(viewer));
            // Under the state lock, as every change of holder is recorded: the timeline has them in their order.
            session.agent.timeline.push("control", json!({"to": "person", "reason": "took"}));
            Some(epoch)
        }
    };
    let Some(epoch) = granted else {
        // Another viewer may still hold control (this takeover did not ask for a free lease).
        session.resume_unheld().await;
        return error(StatusCode::GONE, Code::ViewerLeft, "the viewer left");
    };
    tracing::info!(session = %id, viewer, epoch, "control granted");
    Json(json!({"lease_epoch": epoch})).into_response()
}

async fn give_back(
    State(app): State<Shared>,
    Login(login, _): Login,
    Path(id): Path<String>,
    Json(body): Json<ViewerRef>,
) -> Response {
    detached(give(app, login, id, body)).await
}

async fn give(app: Shared, login: LoginKey, id: String, body: ViewerRef) -> Response {
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let _serial = session.control.lock().await;
    {
        let mut state = session.state.lock().unwrap();
        let holder = Session::viewer_by_token(&state, login, &body.viewer);
        if state.holder.is_none() || state.holder != holder {
            return error(StatusCode::CONFLICT, Code::ControlNotHeld, "this viewer does not hold control");
        }
        Session::give_back(&mut state);
        session.agent.timeline.push("control", json!({"to": "agent", "reason": "gave"}));
        session.close_help(&mut state, "done");
    }
    if let Some(why) = session.resume_unheld().await {
        return coded(StatusCode::BAD_GATEWAY, why);
    }
    tracing::info!(session = %id, "control given back to the agent");
    Json(json!({"ok": true})).into_response()
}

async fn set_settings(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    Json(settings): Json<frame::Settings>,
) -> Response {
    // No viewer is sent more than the installation's maximum.
    let most = app.config.max_fps;
    if !settings.valid() || settings.max_fps > most {
        let (bitrate, fps) = (frame::BITRATE_KBPS, frame::MAX_FPS);
        return error(
            StatusCode::BAD_REQUEST,
            Code::BadRequest,
            format!("bitrate {}-{} kbit/s, frame-rate cap {}-{most}", bitrate.start(), bitrate.end(), fps.start()),
        );
    }
    let Some(session) = app.session(&id) else { return no_session() };
    session.settings.send_replace(settings);
    Json(json!({"ok": true})).into_response()
}

/// The questions the session's agent waits on (see `agent_files`).
async fn list_asks(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let Some(session) = app.session(&id) else { return no_session() };
    Json(crate::agent_files::asks(&session)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    allow: bool,
}

async fn answer_ask(
    State(app): State<Shared>,
    _: Administrator,
    Path((id, ask)): Path<(String, u32)>,
    Json(answer): Json<Answer>,
) -> Response {
    let Some(session) = app.session(&id) else { return no_session() };
    if !crate::agent_files::answer(&session, ask, answer.allow) {
        return error(StatusCode::NOT_FOUND, Code::BadRequest, "the agent no longer waits on that question");
    }
    Json(json!({"ok": true})).into_response()
}

/// What agents may do with files: `downloads` and `transfers`, each `ask`, `allow` or `deny`.
async fn agent_files(State(app): State<Shared>, _: Administrator) -> Response {
    Json(app.agent_files.lock().unwrap().policy).into_response()
}

async fn set_agent_files(
    State(app): State<Shared>,
    _: Administrator,
    Json(policy): Json<crate::agent_files::Policy>,
) -> Response {
    if let Err(why) = app.agent_files.lock().unwrap().set(policy) {
        tracing::error!(%why, "the agent files' permissions could not be written");
        return error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerUnsaved, "the permissions could not be written");
    }
    Json(policy).into_response()
}

/// The administrator's choice, with what replays take now and the disk they are on.
async fn replay_quality(State(app): State<Shared>, _: Administrator) -> Response {
    let store = app.replays.clone();
    let (used, disk) = tokio::task::spawn_blocking(move || store.usage())
        .await
        .unwrap_or((0, crate::replay::Disk { total: 0, available: 0 }));
    let current = app.replay_quality.lock().unwrap().current;
    let mut answer = serde_json::to_value(current).expect("a choice encodes");
    answer["used"] = json!(used);
    answer["disk"] = json!(disk.total);
    unstored(StatusCode::OK, answer)
}

async fn set_replay_quality(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(quality): Json<crate::replay::ReplayQuality>,
) -> Response {
    if !quality.valid() {
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, "no such size");
    }
    if let Err(why) = app.replay_quality.lock().unwrap().set(quality) {
        tracing::error!(%why, "the replay's quality could not be written");
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            Code::ServerUnsaved,
            "the replay's quality could not be saved",
        );
    }
    app.replays.set_percent(quality.disk_percent);
    let store = app.replays.clone();
    tokio::task::spawn_blocking(move || store.sweep());
    replay_quality(State(app), Administrator(login)).await
}

async fn set_network(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    Json(network): Json<Network>,
) -> Response {
    if network.latency_ms > MAX_LATENCY_MS
        || !(0.0..=MAX_LOSS_PERCENT).contains(&network.loss_percent)
        || network.bandwidth_kbps > MAX_BANDWIDTH_KBPS
    {
        return error(
            StatusCode::BAD_REQUEST,
            Code::BadRequest,
            format!(
                "latency up to {MAX_LATENCY_MS} ms, loss 0-{MAX_LOSS_PERCENT} %, bandwidth up to {MAX_BANDWIDTH_KBPS} kbit/s"
            ),
        );
    }
    let Some(session) = app.session(&id) else { return no_session() };
    session.state.lock().unwrap().network = network;
    Json(json!({"ok": true})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentCall {
    tool: String,
    #[serde(default)]
    arguments: Value,
}

/// One tool call of the administrator's: the agent API's body limit (see `tools::BODY_LIMIT`), and a body it refuses
/// answered as JSON, as every other answer of this route is.
async fn agent_call(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    body: Result<Json<AgentCall>, JsonRejection>,
) -> Response {
    let body = match body {
        Ok(Json(body)) => body,
        Err(JsonRejection::BytesRejection(rejection)) => {
            let (status, why) = crate::agent_api::unread(&rejection);
            return error(status, Code::BadRequest, why);
        }
        Err(rejection) => return error(rejection.status(), Code::BadRequest, rejection.body_text()),
    };
    // A session kept as the admin was stopped: what became of it, which a call refused as it stopped is told to ask.
    let Some(session) = app.session(&id) else { return no_session_of(&app, app::Owner::Admin, &id) };
    let (outcome, held) = service::call(&app, app::Owner::Admin, &session, &body.tool, body.arguments, None).await;
    called(outcome, held)
}

/// An agent call's outcome as HTTP, for the administrator's page and the agent API (only an agent's token can be
/// revoked, so that is a bearer refusal), giving back what its answer holds once its bytes are written (see
/// `service::respond`). MCP answers in tool results of its own.
pub(crate) fn called(outcome: Called, held: Option<agent::Held>) -> Response {
    match outcome {
        Called::Done(result) => service::respond(StatusCode::OK, result, held),
        Called::Stopped => error(StatusCode::CONFLICT, Code::SessionFailed, "the session was stopped after a failure"),
        Called::Controlled => error(
            StatusCode::CONFLICT,
            Code::PersonInControl,
            "a person holds control of this session; call the wait_for_control tool, which returns once they give it \
             back",
        ),
        Called::Failed(why) => {
            // Moved in: `json!` would copy it.
            let mut body = json!({"code": Code::ServerFailed.as_str()});
            body["error"] = Value::String(why);
            service::respond(StatusCode::BAD_GATEWAY, body, held)
        }
        Called::Revoked => crate::agent_api::unauthenticated(),
        Called::Unreached => no_session(),
        Called::Busy => busy(),
        Called::AdminStopping => error(
            StatusCode::SERVICE_UNAVAILABLE,
            Code::AdminStopping,
            "the admin is stopping (an update or a restart): no person holds control. Call again with this id once it \
             is back, which then names the session it runs as; a call cut short by the stop may have acted, so read the \
             window before repeating one",
        ),
    }
}

/// `?after=N`: a timeline's events after number N.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct After {
    #[serde(default)]
    after: u64,
}

/// What happened in a session, running or stopped and kept (see `timeline`), after the events the page has: scrubbed
/// with the session's redactions, for the administrator alone, never stored by a cache.
async fn timeline(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Path(id): Path<String>,
    Query(after): Query<After>,
) -> Response {
    if let Some(session) = app.session_for(app.principal(login), &id) {
        let mut page = session.agent.timeline.page(after.after);
        page["label"] = json!(service::label(&session));
        return unstored(StatusCode::OK, service::timeline_scrubbed(&session, page).await);
    }
    service::open_archives(&app).await;
    let Some(recording) = app.runs.recording(&id) else { return no_session() };
    let stopped = app.runs.stopped(&id);
    let after = after.after;
    match tokio::task::spawn_blocking(move || recording.timeline(after)).await.ok().flatten() {
        Some(mut page) => {
            page["stopped"] = json!(stopped);
            unstored(StatusCode::OK, page)
        }
        None => no_session(),
    }
}

/// A session's replay recording, running or stopped and kept (see `replay`), for the administrator alone.
fn recording_of(app: &App, login: LoginKey, id: &str) -> Option<Arc<crate::replay::Recording>> {
    match app.session_for(app.principal(login), id) {
        Some(session) => session.recording.clone(),
        None => app.runs.recording(id),
    }
    .filter(|r| r.recorded)
}

/// What a session's replay holds: when it started, its segments, and whether it records now.
async fn replay_index(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Path(id): Path<String>,
) -> Response {
    service::open_archives(&app).await;
    match recording_of(&app, login, &id) {
        Some(recording) => {
            unstored(StatusCode::OK, tokio::task::spawn_blocking(move || recording.index()).await.unwrap_or_default())
        }
        None => error(StatusCode::NOT_FOUND, Code::NoSession, "this session has no replay"),
    }
}

/// One segment of a session's replay, opened: its records (see `replay`), never stored by a cache.
async fn replay_segment(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Path((id, segment)): Path<(String, u32)>,
) -> Response {
    let Some(recording) = recording_of(&app, login, &id) else {
        return error(StatusCode::NOT_FOUND, Code::NoSession, "this session has no replay");
    };
    match tokio::task::spawn_blocking(move || recording.segment(segment)).await.ok().flatten() {
        // Never more than a client is told to expect.
        Some(records) if records.len() > crate::replay::SEGMENT_LIMIT => {
            error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerFailed, "this segment is larger than a segment may be")
        }
        Some(records) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")],
            records,
        )
            .into_response(),
        None => error(StatusCode::NOT_FOUND, Code::NoSession, "no such segment"),
    }
}

/// A session's replay as still pictures at the instants a range and a rate name (see `frames`), never stored by a cache.
async fn replay_frames(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Path(id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    service::open_archives(&app).await;
    let Some(recording) = recording_of(&app, login, &id) else {
        return error(StatusCode::NOT_FOUND, Code::NoSession, "this session has no replay");
    };
    let asked = match crate::frames::Asked::parse(&query) {
        Ok(asked) => asked,
        Err(why) => return error(StatusCode::BAD_REQUEST, Code::BadRequest, why),
    };
    let Ok(turn) = crate::frames::TURN.try_acquire() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, Code::ReplayBusy, "too many replays are being read as pictures");
    };
    let deadline = std::time::Instant::now() + crate::frames::DEADLINE;
    let answered = tokio::task::spawn_blocking(move || {
        let _turn = turn;
        crate::frames::answer(&*recording, &asked, deadline, crate::frames::Decoded::new())
    })
    .await;
    match answered {
        Ok(answer) => unstored(StatusCode::OK, answer),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::BadRequest, "the replay could not be read"),
    }
}

/// A running session's screen as it is now, small (see `picture`): one AV1 keyframe, never stored by a cache; no
/// content when none came in time. Only to a login still live once it is taken, of a session not ending: the picture
/// is the screen's when it answers, not when it was asked.
async fn picture(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    // The admin page's own; a page of another origin (even of the same site) starts no encoder.
    if headers.get("sec-fetch-site").is_some_and(|v| v.as_bytes() != b"same-origin") {
        return Refusal::Forbidden.into_response();
    }
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let ending = || *session.ended.borrow();
    if ending() {
        return no_session();
    }
    let path = app.config.streams_dir.join(&session.id).join("display.sock");
    let viewer = app.next_viewer.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let taken = crate::picture::take(&path, viewer, ending).await;
    if !app.auth.lock().unwrap().is_live(&login) {
        return Refusal::Unauthenticated.into_response();
    }
    if ending() {
        return no_session();
    }
    match taken {
        Some(keyframe) => (
            StatusCode::OK,
            [(header::CONTENT_TYPE, "application/octet-stream"), (header::CACHE_CONTROL, "no-store")],
            keyframe,
        )
            .into_response(),
        None => (StatusCode::NO_CONTENT, [(header::CACHE_CONTROL, "no-store")]).into_response(),
    }
}

/// The stopped sessions whose timelines are kept, newest first.
async fn list_runs(State(app): State<Shared>, _: Administrator) -> Response {
    service::open_archives(&app).await;
    let store = app.replays.clone();
    let locked = tokio::task::spawn_blocking(move || store.locked()).await.unwrap_or(0);
    // With what waits for the password to start again, and the starts that failed (see `resume`).
    unstored(StatusCode::OK, json!({"runs": app.runs.list(), "locked": locked, "resumes": app.resumes.shown()}))
}

/// Forgets a stopped session's timeline now.
async fn forget_run(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    if app.runs.forget(&id) {
        let store = app.replays.clone();
        let _ = tokio::task::spawn_blocking(move || store.forget(&id)).await;
        Json(json!({"ok": true})).into_response()
    } else {
        no_session()
    }
}

async fn stats(State(app): State<Shared>, Login(login, _): Login, Path(id): Path<String>) -> Response {
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let containers = session.containers(&app.controller).await;
    let viewers: Vec<Value> = session
        .state
        .lock()
        .unwrap()
        .viewers
        .iter()
        .map(|(id, v)| json!({"viewer": id, "token": v.token, "stats": v.stats}))
        .collect();
    Json(json!({"session": describe(&session), "containers": containers, "viewers": viewers})).into_response()
}

/// A request that carries only a name: a new agent token's or a new profile's.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NameBody {
    name: String,
}

/// The administrator's agent tokens (see `tokens`): never in the demo.
/// Skips the agent's open request for a person: it closes, and the agent is told to go on without them (see `person`).
async fn dismiss_help(State(app): State<Shared>, Login(login, _): Login, Path(id): Path<String>) -> Response {
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let mut state = session.state.lock().unwrap();
    if state.help.is_none() {
        return error(StatusCode::CONFLICT, Code::NoHelp, "no request for a person is open");
    }
    state.person_skipped = true;
    session.close_help(&mut state, "dismissed");
    Json(json!({"ok": true})).into_response()
}

async fn notifications(State(app): State<Shared>, _: Administrator) -> Response {
    Json(crate::notify::shown(&app.notify)).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WebhookBody {
    url: String,
}

/// Sets the webhook, with a new secret shown in this response only.
async fn set_notifications(State(app): State<Shared>, _: Administrator, Json(body): Json<WebhookBody>) -> Response {
    let url = body.url.trim();
    if let Err(why) = crate::notify::valid_url(url) {
        return coded(StatusCode::BAD_REQUEST, Coded::new(Code::WebhookUrl, why).with("max", crate::notify::MAX_URL));
    }
    match app.notify.set(url) {
        Ok(secret) => {
            tracing::info!("the webhook was set");
            secret_answer(json!({"url": url, "secret": secret}))
        }
        Err(why) => coded(StatusCode::INTERNAL_SERVER_ERROR, Coded::new(Code::WebhookUnsaved, why)),
    }
}

async fn remove_notifications(State(app): State<Shared>, _: Administrator) -> Response {
    match app.notify.remove() {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(why) => coded(StatusCode::INTERNAL_SERVER_ERROR, Coded::new(Code::WebhookUnsaved, why)),
    }
}

/// Sends the webhook a `test` event and says how it answered.
async fn test_notifications(State(app): State<Shared>, _: Administrator) -> Response {
    if app.notify.url().is_none() {
        return error(StatusCode::CONFLICT, Code::NoWebhook, "no webhook is set");
    }
    match app.notify.test().await {
        Ok(status) if status < 300 => Json(json!({"ok": true, "status": status})).into_response(),
        Ok(status) => coded(
            StatusCode::BAD_GATEWAY,
            Coded::new(Code::WebhookFailed, format!("the webhook answered {status}")).with("status", status),
        ),
        Err(why) => coded(StatusCode::BAD_GATEWAY, Coded::new(Code::WebhookFailed, why)),
    }
}

async fn list_tokens(State(app): State<Shared>, _: Administrator) -> Response {
    Json(json!({"tokens": app.tokens.lock().unwrap().list()})).into_response()
}

/// A new agent token, shown in this response only.
async fn create_token(State(app): State<Shared>, _: Administrator, Json(body): Json<NameBody>) -> Response {
    let created = app.tokens.lock().unwrap().create(&body.name);
    match created {
        Ok((mut listed, token)) => {
            tracing::info!(token = listed["id"].as_str().unwrap_or_default(), "agent token created");
            listed["token"] = json!(token);
            secret_answer(listed)
        }
        Err(crate::tokens::CreateError::BadName) => {
            let why = format!("name it in 1 to {} characters", crate::tokens::MAX_NAME);
            coded(StatusCode::BAD_REQUEST, Coded::new(Code::TokenName, why).with("max", crate::tokens::MAX_NAME))
        }
        Err(crate::tokens::CreateError::TooMany) => {
            let why = format!("at most {} tokens; revoke one first", crate::tokens::MAX_TOKENS);
            coded(StatusCode::CONFLICT, Coded::new(Code::TooManyTokens, why).with("max", crate::tokens::MAX_TOKENS))
        }
        Err(crate::tokens::CreateError::Unsaved(why)) => {
            error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerUnsaved, why)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TokenChange {
    /// That it may start sessions with DevTools (the agent API's and MCP's `devtools`).
    devtools: bool,
}

/// Lets a token start sessions with DevTools, or no longer: the sessions it runs keep the mode they started in.
async fn update_token(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    Json(body): Json<TokenChange>,
) -> Response {
    let Some(id) = crate::tokens::parse_id(&id) else {
        return error(StatusCode::NOT_FOUND, Code::NoToken, "no such token");
    };
    let changed = app.tokens.lock().unwrap().set_devtools(id, body.devtools);
    match changed {
        None => error(StatusCode::NOT_FOUND, Code::NoToken, "no such token"),
        Some(Ok(listed)) => {
            tracing::info!(token = %crate::tokens::id_text(id), devtools = body.devtools, "agent token changed");
            Json(listed).into_response()
        }
        Some(Err(why)) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerUnsaved, why),
    }
}

/// Revokes a token, then stops every session started with it. The token is refused from now on whatever happens to the
/// stops; the revocation is written first, and if that fails the answer says so (it is retried, but a restart before
/// then accepts the token).
async fn revoke_token(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let Some(id) = crate::tokens::parse_id(&id) else {
        return error(StatusCode::NOT_FOUND, Code::NoToken, "no such token");
    };
    detached(async move {
        let revoked = app.tokens.lock().unwrap().revoke(id);
        let unsaved = match revoked {
            None => return error(StatusCode::NOT_FOUND, Code::NoToken, "no such token"),
            Some(saved) => saved.err(),
        };
        tracing::info!(token = %crate::tokens::id_text(id), "agent token revoked");
        app.profiles.lock().unwrap().forget_token(id);
        let owned: Vec<_> =
            app.sessions.lock().unwrap().values().filter(|s| s.owner == app::Owner::Token(id)).cloned().collect();
        let mut failures = Vec::new();
        for session in &owned {
            if let Err(why) = stop(&app, session).await {
                failures.push(format!("{}: {why}", session.id));
            }
        }
        match (unsaved, failures.is_empty()) {
            (None, true) => Json(json!({"ok": true, "stopped": owned.len()})).into_response(),
            (Some(why), _) => error(
                StatusCode::INTERNAL_SERVER_ERROR,
                Code::TokenRevokeUnsaved,
                format!(
                    "the token is refused, but its revocation could not be written; it is written again every few \
                     seconds, and a restart before then would accept the token: {why}"
                ),
            ),
            (None, false) => error(
                StatusCode::BAD_GATEWAY,
                Code::TokenSessionsNotStopped,
                format!("the token is revoked; stopping its sessions failed: {}", failures.join("; ")),
            ),
        }
    })
    .await
}

/// A profile refusal as HTTP: `423 Locked` while no password unlocked the profiles.
fn profile_refused(refused: crate::profiles::Refused) -> Response {
    let (status, why) = refused.answer();
    coded(status, why)
}

/// The saved profiles (see `profiles`), and whether they are unlocked: never in the demo.
async fn list_profiles(State(app): State<Shared>, _: Administrator) -> Response {
    let unlocked = app.auth.lock().unwrap().kek().is_some();
    let (profiles, leftovers) = {
        let stored = app.profiles.lock().unwrap();
        (stored.list(app::Owner::Admin), stored.leftovers())
    };
    let max = crate::profiles::MAX_PROFILES;
    Json(json!({"unlocked": unlocked, "profiles": profiles, "max": max, "leftovers": leftovers})).into_response()
}

/// A new, empty profile: the first session from it starts with a fresh Chrome, and its end saves it.
async fn create_profile(State(app): State<Shared>, _: Administrator, Json(body): Json<NameBody>) -> Response {
    let kek = app.auth.lock().unwrap().kek();
    let created = app.profiles.lock().unwrap().create(&body.name, kek.as_ref());
    match created {
        Ok(listed) => {
            tracing::info!(profile = listed["id"].as_str().unwrap_or_default(), "profile created");
            Json(listed).into_response()
        }
        Err(refused) => profile_refused(refused),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileChange {
    #[serde(default)]
    name: Option<String>,
    /// The agent tokens, by id, and the local MCP clients (`local`) that may start sessions from it.
    #[serde(default)]
    allowed: Option<Vec<String>>,
}

/// Renames a profile, or sets who besides the administrator may use it: only tokens that exist, and `local`.
async fn update_profile(
    State(app): State<Shared>,
    _: Administrator,
    Path(id): Path<String>,
    Json(body): Json<ProfileChange>,
) -> Response {
    if let Some(allowed) = &body.allowed {
        let tokens = app.tokens.lock().unwrap();
        let known =
            |entry: &String| entry == "local" || crate::tokens::parse_id(entry).is_some_and(|id| tokens.is_live(id));
        if !allowed.iter().all(known) {
            return error(StatusCode::BAD_REQUEST, Code::NoToken, "no such token");
        }
    }
    let updated = app.profiles.lock().unwrap().update(&id, body.name.as_deref(), body.allowed.as_deref());
    match updated {
        Ok(listed) => Json(listed).into_response(),
        Err(refused) => profile_refused(refused),
    }
}

/// Deletes a profile and its archive, unless a session uses it. Answered `ok` only when nothing of it is left; called
/// again, it goes on from where it stopped (see `Profiles::delete`).
async fn delete_profile(State(app): State<Shared>, _: Administrator, Path(id): Path<String>) -> Response {
    let deleted = app.profiles.lock().unwrap().delete(&id);
    match deleted {
        Ok(()) => {
            tracing::info!(profile = %id, "profile deleted");
            Json(json!({"ok": true})).into_response()
        }
        Err(refused) => profile_refused(refused),
    }
}

/// Unlocks the saved profiles with the password, after a sign-in that checked none (a passkey's): checked as a login
/// checks it, and counted toward the same backoff when it is wrong.
async fn unlock_profiles(
    State(app): State<Shared>,
    _: Administrator,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    let Some(salt) = app.auth.lock().unwrap().salt() else { return Ok(not_in_the_demo()) };
    let password = body.password;
    check_password(&app, password.clone()).await?;
    Ok(match tokio::task::spawn_blocking(move || keys::derive(&password, &salt)).await {
        Ok(kek) => {
            app.auth.lock().unwrap().unlock(kek);
            tracing::info!("saved profiles unlocked");
            Json(json!({"unlocked": true})).into_response()
        }
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerFailed, e),
    })
}

/// The current password, for a change of the second step: checked as a login checks it, off the async workers and
/// within the same bound on checks at once, and counted toward the same backoff when it is wrong.
async fn check_password(app: &Shared, password: String) -> Result<(), Refusal> {
    let hash = app.auth.lock().unwrap().begin_login()?;
    let shared = app.clone();
    tokio::task::spawn_blocking(move || {
        let matched = Auth::verify_password(&hash, &password);
        shared.auth.lock().unwrap().finish_password_check(matched)
    })
    .await
    .unwrap_or(Err(Refusal::WrongPassword))
}

/// Makes a change of the second step for `login` and ends every other login, as a change of how one signs in must;
/// the streams of the logins ended are closed once the auth lock is let go (see [`App`] for the lock order).
fn change_second_step<T>(
    app: &App,
    login: LoginKey,
    change: impl FnOnce(&mut crate::second_step::SecondStep) -> Result<T, Refusal>,
) -> Result<T, Refusal> {
    let (changed, ended) = {
        let mut auth = app.auth.lock().unwrap();
        // Checked again under the lock: the request's login may have ended (another browser's change ended it) while
        // its body arrived or its password was checked.
        if !auth.is_live(&login) {
            return Err(Refusal::Unauthenticated);
        }
        let changed = change(auth.second_mut()?)?;
        (changed, auth.end_other_logins(login))
    };
    for other in ended {
        app.end_login(other, crate::app::ENDED);
    }
    Ok(changed)
}

/// An answer that holds a secret (the app's, or recovery codes): never stored by the browser or anything between.
fn secret_answer(body: Value) -> Response {
    unstored(StatusCode::OK, body)
}

/// What the second step holds, for the Security page.
async fn security(State(app): State<Shared>, _: Administrator) -> Result<Response, Refusal> {
    let status = app.auth.lock().unwrap().second_mut().and_then(|second| second.status())?;
    Ok(Json(status).into_response())
}

/// Draws a secret for the authenticator app, which turns nothing on until a code from the app confirms it.
async fn begin_app(State(app): State<Shared>, Administrator(login): Administrator) -> Result<Response, Refusal> {
    let (secret, uri) = app.auth.lock().unwrap().second_mut().map(|second| second.begin_app(login))?;
    Ok(secret_answer(json!({"secret": secret, "uri": uri})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfirmApp {
    code: String,
    /// The current password, which replacing an app that is on takes.
    #[serde(default)]
    password: Option<String>,
}

/// Turns the authenticator app on, or replaces it, once a code from the app shows it was added there. The recovery
/// codes are answered when the second step was off until now: this is the one time they are shown.
async fn confirm_app(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(body): Json<ConfirmApp>,
) -> Result<Response, Refusal> {
    let checked = body.password.is_some();
    if let Some(password) = body.password {
        check_password(&app, password).await?;
    }
    let codes = change_second_step(&app, login, |second| second.confirm_app(login, &body.code, checked))?;
    tracing::info!("the authenticator app was turned on; every other login ended");
    Ok(secret_answer(json!({"recovery_codes": codes})))
}

async fn remove_app(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    check_password(&app, body.password).await?;
    change_second_step(&app, login, |second| second.remove_app())?;
    tracing::info!("the authenticator app was turned off; every other login ended");
    Ok(Json(json!({"ok": true})).into_response())
}

/// New recovery codes in place of those left, shown in this answer only.
async fn new_recovery_codes(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    check_password(&app, body.password).await?;
    let codes = change_second_step(&app, login, |second| second.new_recovery_codes())?;
    tracing::info!("new recovery codes replaced the ones left; every other login ended");
    Ok(secret_answer(json!({"recovery_codes": codes})))
}

/// Begins adding a passkey, which takes the current password: a passkey alone opens a login.
async fn begin_passkey(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    check_password(&app, body.password).await?;
    let options = {
        let mut auth = app.auth.lock().unwrap();
        // The login may have ended while its password was checked.
        if auth.is_live(&login) {
            auth.second_mut().and_then(|second| second.begin_passkey(login))
        } else {
            Err(Refusal::Unauthenticated)
        }
    }?;
    Ok(Json(json!({"options": options})).into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewPasskey {
    credential: webauthn_rs::prelude::RegisterPublicKeyCredential,
}

/// Adds the passkey begun by this login. The recovery codes are answered when the second step was off until now.
async fn finish_passkey(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Json(body): Json<NewPasskey>,
) -> Result<Response, Refusal> {
    let codes = change_second_step(&app, login, |second| second.finish_passkey(login, &body.credential))?;
    tracing::info!("a passkey was added; every other login ended");
    Ok(secret_answer(json!({"recovery_codes": codes})))
}

async fn remove_passkey(
    State(app): State<Shared>,
    Administrator(login): Administrator,
    Path(id): Path<String>,
    Json(body): Json<PasswordBody>,
) -> Result<Response, Refusal> {
    check_password(&app, body.password).await?;
    change_second_step(&app, login, |second| second.remove_passkey(&id))?;
    tracing::info!("a passkey was removed; every other login ended");
    Ok(Json(json!({"ok": true})).into_response())
}

#[derive(Deserialize)]
struct WatchQuery {
    viewer: String,
}

async fn watch(
    State(app): State<Shared>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(query): Query<WatchQuery>,
    stream: Option<axum::Extension<crate::server::Stream>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let login = match app.auth.lock().unwrap().check_upgrade(&headers, &app.config.origin) {
        Ok(key) => key,
        Err(r) => return r.into_response(),
    };
    if query.viewer.len() != 32 || !query.viewer.bytes().all(|b| b.is_ascii_hexdigit()) {
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, "the viewer token is 32 hex characters");
    }
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let (place, deadline) = match app.config.demo {
        None => (None, None),
        Some(_) => {
            let Some(deadline) = crate::demo::deadline(&app, login) else {
                return error(StatusCode::GONE, Code::VisitOver, "your visit is over");
            };
            match crate::demo::viewer_place(&session) {
                Some(place) => (Some(place), Some(deadline)),
                None => {
                    return error(
                        StatusCode::TOO_MANY_REQUESTS,
                        Code::DemoOpenElsewhere,
                        "this demo is already open in another tab",
                    );
                }
            }
        }
    };
    upgrade
        .max_message_size(display_protocol::MAX_WEBSOCKET_MESSAGE)
        .max_frame_size(display_protocol::MAX_WEBSOCKET_MESSAGE)
        .write_buffer_size(256 * 1024)
        .max_write_buffer_size(display_protocol::MAX_SERVER_MESSAGE * 2)
        .on_upgrade(move |socket| async move {
            let _stream = stream;
            relay::run(app, session, login, query.viewer, socket, deadline).await;
            // The demo's viewer place is held until the relay ends.
            drop(place);
        })
}

/// A HEAD would claim the ticket without taking the download.
pub async fn no_head() -> StatusCode {
    StatusCode::METHOD_NOT_ALLOWED
}

/// Pieces of one download waiting for the response: a window of them, plus the end.
const PIECES: usize = (display_protocol::FILE_WINDOW / display_protocol::FILE_CHUNK as u64) as usize + 2;
/// Download responses served at once, across every session (each may hold a window in memory): one per session at the
/// most sessions, so a recording in each (itself a download) still leaves room.
pub const MAX_DOWNLOADS: usize = display_protocol::session::MAX_SESSIONS;

async fn download(
    State(app): State<Shared>,
    Login(login, _): Login,
    headers: HeaderMap,
    Path((id, ticket)): Path<(String, String)>,
) -> Response {
    // The admin page's own navigation; another site never carries the Strict cookie, and is refused here as well.
    if headers.get("sec-fetch-site").is_some_and(|v| v.as_bytes() != b"same-origin") {
        return Refusal::Forbidden.into_response();
    }
    use base64::Engine;
    let no_download = || error(StatusCode::NOT_FOUND, Code::NoDownload, "no such download");
    let ticket: Option<[u8; display_protocol::FILE_TICKET]> =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(&ticket).ok().and_then(|t| t.try_into().ok());
    let Some(ticket) = ticket else { return no_download() };
    let Some(session) = app.session_for(app.principal(login), &id) else {
        return no_download();
    };
    if !session.features.downloads {
        return no_download();
    }
    // Checked before the ticket is spent, so a refused fetch can be tried again.
    let Some(slot) = app::Place::take(app.downloads.clone(), MAX_DOWNLOADS) else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            Code::DownloadsBusy,
            "too many downloads at once; try again when one ends",
        );
    };
    let (ticket, to_viewer, wake) = {
        let mut state = session.state.lock().unwrap();
        // Single use, by its own login: taken out whatever happens next.
        let t = match state.tickets.entry(ticket) {
            std::collections::hash_map::Entry::Occupied(t) if t.get().login == login => t.remove(),
            _ => return no_download(),
        };
        let viewer = state.viewers.get(&t.viewer).filter(|_| state.holds(t.viewer, t.lease_epoch));
        let Some(viewer) = viewer else {
            return error(StatusCode::GONE, Code::ControlMoved, "control moved; the download ended");
        };
        (t, viewer.tx.clone(), viewer.wake.clone())
    };
    let (pieces, rx) = tokio::sync::mpsc::channel(PIECES);
    let progress = Arc::new(app::DownloadProgress::default());
    let diversion = app::Diversion {
        file: ticket.file,
        lease_epoch: ticket.lease_epoch,
        size: ticket.size,
        pieces,
        progress: progress.clone(),
    };
    let (taken, answer) = tokio::sync::oneshot::channel();
    if to_viewer.send(app::ToViewer::Download(diversion, taken)).await.is_err()
        || !matches!(tokio::time::timeout(Duration::from_secs(5), answer).await, Ok(Ok(true)))
    {
        return error(StatusCode::GONE, Code::DownloadGone, "the download is no longer available");
    }
    let body = Download {
        _slot: slot,
        app: app.clone(),
        session,
        login,
        viewer: ticket.viewer,
        lease_epoch: ticket.lease_epoch,
        rx,
        progress,
        wake,
        size: ticket.size,
        sent: 0,
        held: None,
        complete: false,
    };
    let mut response = axum::body::Body::from_stream(body).into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    // The person's browser shows progress and time left against it. Its last piece is held back until the end is
    // confirmed, so reaching this length always means the whole, checked download.
    if let Some(size) = ticket.size.filter(|&size| size > 0) {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(size));
    }
    if let Ok(value) = HeaderValue::from_str(&content_disposition(&ticket.name)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    response
}

/// `attachment`, with an ASCII fallback name and the exact name in RFC 8187 form.
pub fn content_disposition(name: &str) -> String {
    let fallback: String =
        name.chars().map(|c| if c.is_ascii_graphic() && c != '"' && c != '\\' { c } else { '_' }).collect();
    let mut exact = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            exact.push(b as char);
        } else {
            exact.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{exact}")
}

/// The response body of one download: what the relay received, checked before every piece against the lease and the
/// login, so a lease change or a logout ends it at once. Ending early is an error, never a clean end, so the person's
/// browser never shows a cut download as complete.
struct Download {
    /// One of the [`MAX_DOWNLOADS`] places.
    _slot: app::Place<Arc<std::sync::atomic::AtomicUsize>>,
    app: Shared,
    session: Arc<Session>,
    login: LoginKey,
    viewer: u64,
    lease_epoch: u32,
    rx: tokio::sync::mpsc::Receiver<app::Piece>,
    progress: Arc<app::DownloadProgress>,
    wake: Arc<tokio::sync::Notify>,
    /// The offered size, the bytes yielded so far, and the last piece, held until the end is confirmed.
    size: Option<u64>,
    sent: u64,
    held: Option<axum::body::Bytes>,
    /// The end was confirmed (only the held piece may still go).
    complete: bool,
}

impl futures_util::Stream for Download {
    type Item = Result<axum::body::Bytes, std::io::Error>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        use std::task::Poll;
        let ended = || Poll::Ready(Some(Err(std::io::Error::other("the download ended before it was complete"))));
        if self.complete {
            return Poll::Ready(None);
        }
        let still = self.session.state.lock().unwrap().holds(self.viewer, self.lease_epoch);
        if !still || !self.app.auth.lock().unwrap().is_live(&self.login) {
            return ended();
        }
        loop {
            match self.rx.poll_recv(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(app::Piece::Data(bytes))) => {
                    self.progress.consumed.fetch_add(bytes.len() as u64, std::sync::atomic::Ordering::Release);
                    self.wake.notify_one();
                    self.sent += bytes.len() as u64;
                    if self.size.is_some_and(|size| self.sent >= size) {
                        // The last piece waits for the confirmed end.
                        self.held = Some(bytes);
                        continue;
                    }
                    return Poll::Ready(Some(Ok(bytes)));
                }
                Poll::Ready(Some(app::Piece::End)) => {
                    self.complete = true;
                    // Only now does the person hear the download ended (see the relay's `delivering`).
                    self.progress.delivered.store(true, std::sync::atomic::Ordering::Release);
                    self.wake.notify_one();
                    return Poll::Ready(self.held.take().map(Ok));
                }
                Poll::Ready(Some(app::Piece::Fail) | None) => return ended(),
            }
        }
    }
}

impl Drop for Download {
    fn drop(&mut self) {
        self.progress.dropped.store(true, std::sync::atomic::Ordering::Release);
        self.wake.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    use super::*;

    /// Every route that administers the installation, with a body it would accept.
    const ADMINISTRATOR_ROUTES: [(&str, &str, &str); 24] = [
        ("POST", "/api/sessions", r#"{"url": "https://a/"}"#),
        ("DELETE", "/api/sessions/abc", ""),
        ("PUT", "/api/sessions/abc/settings", r#"{"bitrate_kbps": 2500, "max_fps": 60}"#),
        ("PUT", "/api/sessions/abc/network", r#"{"latency_ms": 0, "loss_percent": 0, "bandwidth_kbps": 0}"#),
        ("POST", "/api/sessions/abc/agent", r#"{"tool": "list_windows"}"#),
        ("GET", "/api/tokens", ""),
        ("POST", "/api/tokens", r#"{"name": "a"}"#),
        ("PUT", "/api/tokens/abc", r#"{"devtools": true}"#),
        ("DELETE", "/api/tokens/abc", ""),
        ("GET", "/api/security", ""),
        ("POST", "/api/security/app", ""),
        ("POST", "/api/security/app/confirm", r#"{"code": "000000"}"#),
        ("POST", "/api/security/passkeys/finish", "{}"),
        ("GET", "/api/profiles", ""),
        ("POST", "/api/profiles", r#"{"name": "a"}"#),
        ("PUT", "/api/profiles/abc", r#"{"name": "b"}"#),
        ("DELETE", "/api/profiles/abc", ""),
        ("GET", "/api/egresses", ""),
        ("GET", "/api/egresses/options", ""),
        ("POST", "/api/egresses", r#"{"name": "a", "proxy": "http://p.example:8080"}"#),
        ("PATCH", "/api/egresses/abc", r#"{"name": "b"}"#),
        ("DELETE", "/api/egresses/abc", ""),
        ("POST", "/api/egresses/check", r#"{"proxy": "http://p.example:8080"}"#),
        ("POST", "/api/egresses/abc/check", ""),
    ];

    /// The admin's own address in [`app::test_app`].
    const ORIGIN: &str = "https://localhost:9443";

    /// `body` (none when it is empty) to `path` by `method`, as the admin's own page sends it from `origin`, with
    /// `login`'s cookie and CSRF token if any: the status, the headers, and the JSON answered (null for none).
    async fn request(
        app: &Shared,
        method: &str,
        path: &str,
        origin: &str,
        body: impl ToString,
        login: Option<(&str, &str)>,
    ) -> (StatusCode, HeaderMap, Value) {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::ORIGIN, origin)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some((cookie, csrf)) = login {
            request =
                request.header(header::COOKIE, format!("{}={cookie}", auth::COOKIE)).header(auth::CSRF_HEADER, csrf);
        }
        let response = router(app.clone()).oneshot(request.body(Body::from(body.to_string())).unwrap()).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, parts.headers, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    /// The login cookie an answer sets, if any.
    fn cookie_set(headers: &HeaderMap) -> Option<String> {
        let set = headers.get(header::SET_COOKIE)?.to_str().unwrap();
        Some(set.strip_prefix(&format!("{}=", auth::COOKIE)).and_then(|c| c.split(';').next()).unwrap().to_owned())
    }

    #[tokio::test]
    async fn administrator_routes_need_a_login_and_refuse_every_demo_visitor() {
        let demo = app::test_app(true);
        let (cookie, csrf) = demo.auth.lock().unwrap().open_login();
        for (method, path, body) in ADMINISTRATOR_ROUTES {
            assert_eq!(request(&demo, method, path, ORIGIN, body, None).await.0, StatusCode::UNAUTHORIZED, "{path}");
            let status = request(&demo, method, path, ORIGIN, body, Some((&cookie, &csrf))).await.0;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} {path}");
        }
        // Outside the demo, the same login reaches them: no such session or token here, or a body it took.
        let app = app::test_app(false);
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        for (method, path, body) in ADMINISTRATOR_ROUTES {
            assert_eq!(request(&app, method, path, ORIGIN, body, None).await.0, StatusCode::UNAUTHORIZED, "{path}");
            let status = request(&app, method, path, ORIGIN, body, Some((&cookie, &csrf))).await.0;
            assert!(![StatusCode::UNAUTHORIZED, StatusCode::FORBIDDEN].contains(&status), "{method} {path}: {status}");
        }
    }

    #[tokio::test]
    async fn the_administrator_s_tool_call_fits_the_longest_text_and_a_larger_body_is_refused_as_json() {
        let app = app::test_app(false);
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let call =
            |body: String| request(&app, "POST", "/api/sessions/none/agent", ORIGIN, body, Some((&cookie, &csrf)));
        // A text of 65,536 code points (see `tools::BODY_LIMIT`), each written as a surrogate pair's two escapes.
        let text = r"\ud83d\ude00".repeat(65_536);
        let longest = format!(r#"{{"tool":"type_text","arguments":{{"text":"{text}","pid":1,"window_id":2}}}}"#);
        let (status, _, body) = call(longest).await;
        assert_eq!((status, &body["error"]), (StatusCode::NOT_FOUND, &json!("no such session")), "read in full");
        let larger =
            format!(r#"{{"tool":"type_text","arguments":{{"text":"{}"}}}}"#, "a".repeat(crate::tools::BODY_LIMIT));
        let (status, _, body) = call(larger).await;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(body["error"].as_str().is_some_and(|e| e.contains("larger than")), "{body}");
        let (status, _, body) = call(r#"{"tool": 1}"#.into()).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(body["error"].is_string(), "{body}");
    }

    #[tokio::test]
    async fn saved_profiles_unlock_with_the_password_and_a_locked_or_used_one_starts_no_session() {
        let (app, cookie, csrf) = enrolled().await;
        let (status, _, made) =
            request(&app, "POST", "/api/profiles", ORIGIN, json!({"name": "Personal"}), Some((&cookie, &csrf))).await;
        assert_eq!(status, StatusCode::OK, "setting the password unlocked them: {made}");
        let id = made["id"].as_str().unwrap().to_owned();
        // A restart, then a sign-in that checked no password (a passkey's): the profiles are locked.
        let mut restarted = Auth::load(&app.config.state_dir, true).unwrap();
        let (cookie, csrf) = restarted.open_login();
        *app.auth.lock().unwrap() = restarted;
        let login = Some((cookie.as_str(), csrf.as_str()));
        let (_, _, listed) = request(&app, "GET", "/api/profiles", ORIGIN, "", login).await;
        assert_eq!((&listed["unlocked"], &listed["profiles"][0]["name"]), (&json!(false), &json!("Personal")));
        let start = json!({"url": "https://a.test/", "profile": id});
        let (status, _, refused) = request(&app, "POST", "/api/sessions", ORIGIN, start.clone(), login).await;
        assert_eq!(status, StatusCode::LOCKED, "{refused}");
        let (status, _, _) = request(&app, "POST", "/api/profiles", ORIGIN, json!({"name": "Work"}), login).await;
        assert_eq!(status, StatusCode::LOCKED);
        let (status, _, wrong) =
            request(&app, "POST", "/api/profiles/unlock", ORIGIN, json!({"password": "wrong one!!!"}), login).await;
        assert_eq!((status, &wrong["code"]), (StatusCode::FORBIDDEN, &json!("wrong-password")));
        let unlock = json!({"password": "correct horse battery"});
        assert_eq!(request(&app, "POST", "/api/profiles/unlock", ORIGIN, unlock, login).await.0, StatusCode::OK);
        assert_eq!(request(&app, "GET", "/api/profiles", ORIGIN, "", login).await.2["unlocked"], true);
        // In use by another session: neither started from nor deleted.
        let kek = app.auth.lock().unwrap().kek();
        let held = app.profiles.lock().unwrap().reserve(app::Owner::Admin, &id, "0123456789ab", kek.as_ref()).unwrap();
        assert_eq!(request(&app, "POST", "/api/sessions", ORIGIN, start, login).await.0, StatusCode::CONFLICT);
        let path = format!("/api/profiles/{id}");
        assert_eq!(request(&app, "DELETE", &path, ORIGIN, "", login).await.0, StatusCode::CONFLICT);
        app.profiles.lock().unwrap().release(&held.id, "0123456789ab");
        let (status, _, _) = request(&app, "PUT", &path, ORIGIN, json!({"allowed": ["0123456789abcdef"]}), login).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "only a token that exists");
        let (status, _, changed) =
            request(&app, "PUT", &path, ORIGIN, json!({"name": "Mine", "allowed": ["local"]}), login).await;
        assert_eq!(
            (status, &changed["name"], &changed["allowed"]),
            (StatusCode::OK, &json!("Mine"), &json!(["local"]))
        );
        assert_eq!(request(&app, "DELETE", &path, ORIGIN, "", login).await.0, StatusCode::OK);
        assert_eq!(request(&app, "DELETE", &path, ORIGIN, "", login).await.0, StatusCode::OK, "nothing left, as asked");
    }

    #[tokio::test]
    async fn revoking_a_token_ends_its_reach_into_a_run_the_person_resumed_and_leaves_that_run_running() {
        let app = app::test_app(false);
        let (listed, token) = app.tokens.lock().unwrap().create("t").unwrap();
        let token_id = listed["id"].as_str().unwrap().to_owned();
        let who = app::Owner::Token(crate::tokens::parse_id(&token_id).unwrap());
        let kek = crate::keys::derive("correct horse battery", &[1; crate::keys::SALT]);
        let id = app.profiles.lock().unwrap().create("x.com", Some(&kek)).unwrap()["id"].as_str().unwrap().to_owned();
        app.profiles.lock().unwrap().update(&id, None, Some(std::slice::from_ref(&token_id))).unwrap();
        // The person resumed it from the admin page.
        let mut resumed = app::Session::test("aaaaaaaaaaaa", app::Owner::Admin, app::Features::default());
        let reserved = app.profiles.lock().unwrap().reserve(app::Owner::Admin, &id, &resumed.id, Some(&kek));
        resumed.profile = Some(reserved.unwrap());
        let resumed = Arc::new(resumed);
        app.sessions.lock().unwrap().insert(resumed.id.clone(), resumed.clone());
        assert!(app.session_for(who, &resumed.id).is_some(), "the token reaches it");
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let path = format!("/api/tokens/{token_id}");
        let (status, _, body) = request(&app, "DELETE", &path, ORIGIN, "", Some((&cookie, &csrf))).await;
        assert_eq!((status, &body), (StatusCode::OK, &json!({"ok": true, "stopped": 0})), "it started none");
        assert_eq!(app.tokens.lock().unwrap().authenticate(&token), None, "the token is refused");
        assert!(app.session_for(who, &resumed.id).is_none(), "and reaches it no longer");
        assert!(app.session(&resumed.id).is_some() && !*resumed.ended.borrow(), "while the person's run goes on");
    }

    #[tokio::test]
    async fn a_run_the_administrator_let_agents_reach_is_theirs_for_that_run_alone() {
        let app = app::test_app(false);
        let (listed, _) = app.tokens.lock().unwrap().create("t").unwrap();
        let token_id = listed["id"].as_str().unwrap().to_owned();
        let who = app::Owner::Token(crate::tokens::parse_id(&token_id).unwrap());
        let (other, _) = app.tokens.lock().unwrap().create("u").unwrap();
        let other = app::Owner::Token(crate::tokens::parse_id(other["id"].as_str().unwrap()).unwrap());
        let named = [token_id.clone(), "local".to_owned(), token_id.clone()];
        assert_eq!(agents_of(&app, &named).unwrap(), vec![who, app::Owner::Local], "each once");
        for bad in ["0123456789abcdef", "everyone", ""] {
            assert!(agents_of(&app, &[bad.to_owned()]).is_err(), "{bad:?}");
        }
        let mut run = app::Session::test("aaaaaaaaaaaa", app::Owner::Admin, app::Features::default());
        run.allowed = agents_of(&app, std::slice::from_ref(&token_id)).unwrap();
        let run = Arc::new(run);
        app.sessions.lock().unwrap().insert(run.id.clone(), run.clone());
        assert!(app.session_for(who, &run.id).is_some(), "the token it names reaches it");
        assert!(app.session_for(other, &run.id).is_none() && app.session_for(app::Owner::Local, &run.id).is_none());
        assert_eq!(crate::service::sessions_of(&app, who).len(), 1, "and lists it");
        // Revoked, the token reaches it no longer; the run goes on.
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let path = format!("/api/tokens/{token_id}");
        assert_eq!(request(&app, "DELETE", &path, ORIGIN, "", Some((&cookie, &csrf))).await.0, StatusCode::OK);
        assert!(app.session_for(who, &run.id).is_none(), "revoked, it reaches the run no more");
        assert!(agents_of(&app, std::slice::from_ref(&token_id)).is_err(), "a revoked token is no one to let in");
        // A saved session's agents are its profile's alone.
        for agents in [json!(["local"]), json!([]), json!(null)] {
            let body = json!({"url": "https://a.test/", "profile": "0123456789abcdef", "agents": agents});
            let (status, _, refused) =
                request(&app, "POST", "/api/sessions", ORIGIN, body, Some((&cookie, &csrf))).await;
            assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("bad-request")), "{refused}");
        }
        assert!(app.session(&run.id).is_some() && !*run.ended.borrow());
    }

    #[tokio::test]
    async fn an_agent_starts_a_session_with_devtools_only_when_its_token_may() {
        let app = app::test_app(false);
        let (listed, _) = app.tokens.lock().unwrap().create("t").unwrap();
        let token_id = listed["id"].as_str().unwrap().to_owned();
        let who = app::Owner::Token(crate::tokens::parse_id(&token_id).unwrap());
        let create: crate::agent_api::Create =
            serde_json::from_value(json!({"url": "https://a.test/", "devtools": true})).unwrap();
        for owner in [who, app::Owner::Local] {
            let refused = crate::agent_api::start(&app, owner, &create).await.unwrap_err();
            assert_eq!((refused.status, refused.why.code), (StatusCode::FORBIDDEN, Code::Forbidden), "{owner:?}");
        }
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let path = format!("/api/tokens/{token_id}");
        let (status, _, changed) =
            request(&app, "PUT", &path, ORIGIN, json!({"devtools": true}), Some((&cookie, &csrf))).await;
        assert_eq!((status, &changed["devtools"]), (StatusCode::OK, &json!(true)));
        assert_eq!(
            request(&app, "GET", "/api/tokens", ORIGIN, "", Some((&cookie, &csrf))).await.2["tokens"][0]["devtools"],
            true
        );
        // Allowed now, it gets past that check (this test app has no controller to start it on).
        let further = crate::agent_api::start(&app, who, &create).await.unwrap_err();
        assert_ne!(further.why.code, Code::Forbidden, "{}", further.why);
        let refused = crate::agent_api::start(&app, app::Owner::Local, &create).await.unwrap_err();
        assert_eq!(refused.why.code, Code::Forbidden, "the local clients never may");
        let (status, _, _) = request(
            &app,
            "PUT",
            "/api/tokens/0123456789abcdef",
            ORIGIN,
            json!({"devtools": true}),
            Some((&cookie, &csrf)),
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// An installation whose password is set, and the login that setting it opened, with the login's own cookie.
    async fn enrolled() -> (app::TestApp, String, String) {
        let app = app::test_app(false);
        let body = json!({"password": "correct horse battery"});
        let (status, headers, body) = request(&app, "POST", "/api/enroll", ORIGIN, body, None).await;
        assert_eq!(status, StatusCode::OK);
        let cookie = cookie_set(&headers).unwrap();
        assert_eq!(headers[header::SET_COOKIE], auth::set_cookie(&cookie), "the login's own cookie");
        let csrf = body["csrf"].as_str().unwrap().to_owned();
        (app, cookie, csrf)
    }

    #[tokio::test]
    async fn a_watch_lookup_requires_login_and_does_not_treat_an_unknown_id_as_pending() {
        let app = app::test_app(false);
        let path = "/api/sessions?watch=0123456789ab";
        assert_eq!(request(&app, "GET", path, ORIGIN, "", None).await.0, StatusCode::UNAUTHORIZED);

        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let login = Some((cookie.as_str(), csrf.as_str()));
        let (status, headers, body) = request(&app, "GET", path, ORIGIN, "", login).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert_eq!(body, json!({"sessions": []}));
        let (status, _, _) = request(&app, "GET", "/api/sessions?watch=invalid", ORIGIN, "", login).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn the_authenticator_app_turns_on_signs_in_with_its_code_and_turns_off_with_the_password() {
        let (app, cookie, csrf) = enrolled().await;
        let login = Some((cookie.as_str(), csrf.as_str()));
        let other = app.auth.lock().unwrap().open_login();
        let (status, _, drawn) = request(&app, "POST", "/api/security/app", ORIGIN, "null", login).await;
        assert_eq!(status, StatusCode::OK);
        assert!(drawn["uri"].as_str().unwrap().starts_with("otpauth://totp/easi.run:admin?secret="), "{drawn}");
        let code = app.auth.lock().unwrap().second_mut().unwrap().test_code(0);
        let (status, _, confirmed) =
            request(&app, "POST", "/api/security/app/confirm", ORIGIN, json!({"code": code}), login).await;
        assert_eq!(status, StatusCode::OK, "{confirmed}");
        assert_eq!(confirmed["recovery_codes"].as_array().map(Vec::len), Some(10));
        assert!(!app.auth.lock().unwrap().is_live(&auth::key_of(&other.0)), "the other login ended");
        assert!(app.auth.lock().unwrap().is_live(&auth::key_of(&cookie)), "this one stays");

        // The password now answers with a pending step and no cookie; its code opens the login.
        let password = json!({"password": "correct horse battery"});
        let (status, headers, answer) = request(&app, "POST", "/api/login", ORIGIN, password.clone(), None).await;
        assert_eq!((status, cookie_set(&headers)), (StatusCode::OK, None), "{answer}");
        let step = answer["second_step"]["step"].as_str().unwrap().to_owned();
        assert_eq!(answer["second_step"]["app"], true);
        let answered =
            |code: &str| request(&app, "POST", "/api/login/code", ORIGIN, json!({"step": step, "code": code}), None);
        let (status, headers, _) = answered(&code).await;
        assert_eq!((status, cookie_set(&headers)), (StatusCode::UNAUTHORIZED, None), "the confirming code is used");
        let next = app.auth.lock().unwrap().second_mut().unwrap().test_code(1);
        let (status, headers, signed_in) = answered(&next).await;
        assert_eq!(status, StatusCode::OK);
        assert!(cookie_set(&headers).is_some() && signed_in["csrf"].is_string());
        let (status, _, again) = answered(&next).await;
        assert_eq!((status, &again["code"]), (StatusCode::UNAUTHORIZED, &json!("login-again")), "single use");

        // Turning it off takes the current password, refused without ending the login.
        let wrong = json!({"password": "not my password"});
        let (status, _, refused) = request(&app, "POST", "/api/security/app/remove", ORIGIN, wrong, login).await;
        assert_eq!((status, &refused["code"]), (StatusCode::FORBIDDEN, &json!("wrong-password")));
        let (status, _, _) = request(&app, "POST", "/api/security/app/remove", ORIGIN, json!({}), login).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "no password at all");
        let (status, _, _) = request(&app, "POST", "/api/security/app/remove", ORIGIN, password.clone(), login).await;
        assert_eq!(status, StatusCode::OK);
        let (status, headers, answer) = request(&app, "POST", "/api/login", ORIGIN, password, None).await;
        let set = cookie_set(&headers);
        assert!(status == StatusCode::OK && set.is_some() && answer["csrf"].is_string(), "the password alone again");
    }

    #[tokio::test]
    async fn signing_in_again_ends_the_login_this_browser_had() {
        let app = app::test_app(false);
        let hash = Auth::hash_password("correct horse battery").unwrap();
        let (first, csrf) = app.auth.lock().unwrap().complete_enrollment(hash, None).unwrap();
        let (other, _) = app.auth.lock().unwrap().open_login();
        let password = json!({"password": "correct horse battery"});
        // A wrong password leaves it as it was.
        let wrong = json!({"password": "not the password"});
        let (status, _, _) = request(&app, "POST", "/api/login", ORIGIN, wrong, Some((&first, &csrf))).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(app.auth.lock().unwrap().is_live(&auth::key_of(&first)));

        let (status, headers, _) = request(&app, "POST", "/api/login", ORIGIN, password, Some((&first, &csrf))).await;
        assert_eq!(status, StatusCode::OK);
        let second = cookie_set(&headers).expect("a new cookie");
        assert!(!app.auth.lock().unwrap().is_live(&auth::key_of(&first)), "the login it replaced ended");
        assert!(app.auth.lock().unwrap().is_live(&auth::key_of(&second)));
        assert!(app.auth.lock().unwrap().is_live(&auth::key_of(&other)), "another browser's stays");
    }

    #[tokio::test]
    async fn every_change_of_the_second_step_but_turning_the_app_on_takes_the_current_password() {
        let (app, cookie, csrf) = enrolled().await;
        let login = Some((cookie.as_str(), csrf.as_str()));
        let wrong = json!({"password": "not my password"});
        for path in [
            "/api/security/passkeys",
            "/api/security/passkeys/abc/remove",
            "/api/security/app/remove",
            "/api/security/recovery",
        ] {
            let (status, _, body) = request(&app, "POST", path, ORIGIN, wrong.clone(), login).await;
            assert_eq!((status, &body["code"]), (StatusCode::FORBIDDEN, &json!("wrong-password")), "{path}");
        }
        let right = json!({"password": "correct horse battery"});
        let (status, _, body) = request(&app, "POST", "/api/security/passkeys", ORIGIN, right, login).await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["options"]["publicKey"]["rp"]["id"], "localhost");
        let (_, _, shown) = request(&app, "GET", "/api/status", ORIGIN, "", None).await;
        assert_eq!(shown["passkey"], false, "none added yet");
    }

    #[tokio::test]
    async fn a_passkey_signs_in_in_place_of_the_password_and_leaves_the_profiles_locked() {
        let (app, cookie, csrf) = enrolled().await;
        let login = Some((cookie.as_str(), csrf.as_str()));
        let mut key = crate::second_step::tests::SoftKey::new();
        let password = json!({"password": "correct horse battery"});
        let (_, _, begun) = request(&app, "POST", "/api/security/passkeys", ORIGIN, password, login).await;
        let added = json!({"credential": key.registration(&begun["options"])});
        let (status, _, added) = request(&app, "POST", "/api/security/passkeys/finish", ORIGIN, added, login).await;
        assert_eq!((status, added["recovery_codes"].as_array().map(Vec::len)), (StatusCode::OK, Some(10)), "{added}");
        // After a restart the login screen offers it, and it signs in alone; no password derived the profiles' key.
        let mut restarted = Auth::load(&app.config.state_dir, true).unwrap();
        restarted.offer_passkeys(ORIGIN);
        *app.auth.lock().unwrap() = restarted;
        assert_eq!(request(&app, "GET", "/api/status", ORIGIN, "", None).await.2["passkey"], true);
        let (status, _, begun) = request(&app, "POST", "/api/login/passkey", ORIGIN, "", None).await;
        assert_eq!(status, StatusCode::OK, "{begun}");
        let signed = key.assertion(&begun["options"]);
        let answer = json!({"ceremony": begun["ceremony"], "credential": signed});
        let finish = |answer: Value| request(&app, "POST", "/api/login/passkey/finish", ORIGIN, answer, None);
        let (status, headers, opened) = finish(answer.clone()).await;
        assert_eq!(status, StatusCode::OK, "{opened}");
        let (cookie, csrf) = (cookie_set(&headers).unwrap(), opened["csrf"].as_str().unwrap().to_owned());
        let login = Some((cookie.as_str(), csrf.as_str()));
        assert_eq!(request(&app, "GET", "/api/me", ORIGIN, "", login).await.2["csrf"], csrf.as_str());
        assert_eq!(request(&app, "GET", "/api/profiles", ORIGIN, "", login).await.2["unlocked"], false);
        // From another address, refused before anything is checked.
        let (status, _, _) = request(&app, "POST", "/api/login/passkey", "https://127.0.0.1:9443", "", None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        // The same answer to a new ceremony signs in nobody, and counts toward the backoff as a wrong password does.
        for _ in 0..5 {
            let (_, _, begun) = request(&app, "POST", "/api/login/passkey", ORIGIN, "", None).await;
            let replayed = json!({"ceremony": begun["ceremony"], "credential": signed});
            let (status, headers, _) = finish(replayed).await;
            assert_eq!((status, cookie_set(&headers)), (StatusCode::UNAUTHORIZED, None));
        }
        let (status, _, _) = request(&app, "POST", "/api/login/passkey", ORIGIN, "", None).await;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn a_change_of_the_second_step_by_a_login_that_ended_meanwhile_is_refused() {
        let app = app::test_app(false);
        let (cookie, _) = app.auth.lock().unwrap().open_login();
        let login = auth::key_of(&cookie);
        app.auth.lock().unwrap().logout(login);
        let changed = change_second_step(&app, login, |second| second.new_recovery_codes());
        assert_eq!(changed.err(), Some(Refusal::Unauthenticated));
    }

    #[tokio::test]
    async fn a_demo_visitor_s_browser_speaks_their_page_s_language_and_only_one_the_demo_s_pages_speak() {
        let socket = crate::private::test_dir("api-demo");
        let (controller, asked) = checking_controller(&socket, Vec::new());
        let demo = app::test_app_with(true, controller);
        std::fs::create_dir_all(&demo.config.streams_dir).unwrap();
        crate::demo::open(&demo);
        let shared: Shared = (*demo).clone();
        let visit = |body: Value| {
            let demo = shared.clone();
            async move {
                let (status, _, answer) = demo_login_as_a_page(&demo, "203.0.113.7", body, None).await;
                (status, answer)
            }
        };
        let (status, refused) = visit(json!({"locale": "pt-br"})).await;
        assert_eq!(
            (status, &refused["error"]),
            (StatusCode::BAD_REQUEST, &json!("the demo does not speak that language"))
        );
        // Each start reaches the controller (which refuses it), once the demo is open and the last one's place is back.
        for body in [json!({"locale": "ja"}), json!({"locale": "en"}), json!({})] {
            for _ in 0..500 {
                let (_, answer) = visit(body.clone()).await;
                if !["demo-opening", "demo-yours"].contains(&answer["code"].as_str().unwrap_or_default()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let created: Vec<Value> = asked
            .lock()
            .unwrap()
            .iter()
            .filter(|r| r["op"] == "create_session")
            .map(|r| r["languages"].clone())
            .collect();
        assert_eq!(created, [json!(["ja", "en"]), json!(["en"]), json!(["en-US"])], "the installation's without one");
    }

    /// An open demo whose every start succeeds (its display opens its stream socket at once), with every request its
    /// controller got, and the directory of its socket.
    async fn starting_demo() -> (app::TestApp, Arc<std::sync::Mutex<Vec<Value>>>, crate::private::TestDir) {
        starting_demo_held(Arc::new(tokio::sync::Semaphore::new(tokio::sync::Semaphore::MAX_PERMITS))).await
    }

    /// [`starting_demo`], each browser opening only once `opened` has a permit for it.
    async fn starting_demo_held(
        opened: Arc<tokio::sync::Semaphore>,
    ) -> (app::TestApp, Arc<std::sync::Mutex<Vec<Value>>>, crate::private::TestDir) {
        use tokio::io::AsyncWriteExt;
        let socket = crate::private::test_dir("api-demo-starts");
        let asked = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let streams = Arc::new(std::sync::OnceLock::<std::path::PathBuf>::new());
        let (log, dir) = (asked.clone(), streams.clone());
        let controller = crate::controller::fake(socket.join("controller.sock"), move |request, mut stream| {
            log.lock().unwrap().push(request.clone());
            let display = (request["op"] == "create_session")
                .then(|| dir.get().unwrap().join(request["session"].as_str().unwrap()).join("display.sock"));
            let opened = opened.clone();
            async move {
                if let Some(display) = display {
                    opened.acquire().await.unwrap().forget();
                    std::fs::write(display, "").unwrap();
                }
                stream.get_mut().write_all(b"{\"ok\":true,\"exited\":true}\n").await.unwrap()
            }
        });
        let demo = app::test_app_with(true, controller);
        streams.set(demo.config.streams_dir.clone()).unwrap();
        std::fs::create_dir_all(&demo.config.streams_dir).unwrap();
        crate::demo::open(&demo);
        // Open once the cleanup of earlier runs is done.
        while !crate::demo::is_open(&demo) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        (demo, asked, socket)
    }

    /// One demo login request from `address` with `body`, and `cookie` if given: its status, the cookie it sets, and
    /// its body.
    async fn demo_ask(
        demo: &Shared,
        address: &str,
        body: &Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Option<String>, Value) {
        let mut request = Request::post("/api/login")
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .header("cf-connecting-ip", address);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, format!("{}={cookie}", auth::COOKIE));
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let (parts, body) = router(demo.clone()).oneshot(request).await.unwrap().into_parts();
        let bytes = axum::body::to_bytes(body, usize::MAX).await.unwrap();
        (parts.status, cookie_set(&parts.headers), serde_json::from_slice::<Value>(&bytes).unwrap_or(Value::Null))
    }

    /// A demo login as the door makes it: answered `opening`, it asks again with the login it got, which waits for the
    /// visit. The cookie is the one either set.
    async fn demo_login_as_a_page(
        demo: &Shared,
        address: &str,
        body: Value,
        cookie: Option<&str>,
    ) -> (StatusCode, Option<String>, Value) {
        let (status, set, answer) = demo_ask(demo, address, &body, cookie).await;
        if answer["opening"] != true {
            return (status, set, answer);
        }
        let (status, again, answer) = demo_ask(demo, address, &body, set.as_deref().or(cookie)).await;
        (status, set.or(again), answer)
    }

    /// A demo login from `address`, asking for `locale`, with `cookie` if given, as the door makes it.
    async fn demo_visit(
        demo: &Shared,
        address: &str,
        locale: &str,
        cookie: Option<&str>,
    ) -> (StatusCode, Option<String>, Value) {
        demo_login_as_a_page(demo, address, json!({"locale": locale}), cookie).await
    }

    /// The languages of each browser `asked` started, in order.
    fn started(asked: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
        let asked = asked.lock().unwrap();
        asked.iter().filter(|r| r["op"] == "create_session").map(|r| r["languages"].clone()).collect()
    }

    #[tokio::test]
    async fn a_demo_visit_starts_whatever_becomes_of_its_request_and_the_page_reloaded_gets_that_very_one() {
        let (demo, asked, _socket) = starting_demo().await;
        // The login goes back before the browser opens, so the page has it even if it goes away now.
        let (status, cookie, answer) = demo_ask(&demo, "203.0.113.7", &json!({"locale": "en"}), None).await;
        assert_eq!((status, &answer["opening"], &answer["demo"]), (StatusCode::OK, &json!(true), &Value::Null));
        let cookie = cookie.expect("the login, at once");
        // Nobody asks again, and the browser opens all the same.
        while started(&asked).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        // The page, reloaded, gets that visit with its login: no other browser starts, and none is stopped.
        let (status, again, answer) = demo_ask(&demo, "203.0.113.7", &json!({"locale": "en"}), Some(&cookie)).await;
        assert_eq!((status, again), (StatusCode::OK, None), "{answer}");
        let created = asked.lock().unwrap().iter().find(|r| r["op"] == "create_session").unwrap()["session"].clone();
        assert_eq!(answer["demo"]["session"], created);
        assert_eq!(started(&asked), [json!(["en"])]);
        assert!(!asked.lock().unwrap().iter().any(|r| r["op"] == "stop_session"));
    }

    #[tokio::test]
    async fn a_demo_page_asking_after_its_browser_failed_to_open_learns_why_and_its_next_try_starts_afresh() {
        let socket = crate::private::test_dir("api-demo-failed");
        let (controller, asked) = checking_controller(&socket, Vec::new());
        let demo = app::test_app_with(true, controller);
        std::fs::create_dir_all(&demo.config.streams_dir).unwrap();
        crate::demo::open(&demo);
        while !crate::demo::is_open(&demo) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let body = json!({"locale": "en"});
        let (_, cookie, answer) = demo_ask(&demo, "203.0.113.7", &body, None).await;
        assert_eq!(answer["opening"], true);
        let cookie = cookie.unwrap();
        // The controller refused the browser before the page asked again.
        while started(&asked).is_empty() || crate::demo::active_session(&demo, auth::key_of(&cookie)).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (status, _, answer) = demo_ask(&demo, "203.0.113.7", &body, Some(&cookie)).await;
        assert!(status.is_server_error(), "{status} {answer}");
        assert_ne!(answer["opening"], true, "the failure, not a new start");
        assert_eq!(started(&asked).len(), 1);
        let gone = request(&demo, "GET", "/api/me", ORIGIN, "", Some((&cookie, ""))).await;
        assert_eq!(gone.0, StatusCode::UNAUTHORIZED, "the login ended with it");
    }

    #[tokio::test]
    async fn a_demo_visitor_who_logs_out_while_their_browser_opens_leaves_no_visit() {
        let opened = Arc::new(tokio::sync::Semaphore::new(0));
        let (demo, asked, _socket) = starting_demo_held(opened.clone()).await;
        let body = json!({"locale": "en"});
        let (_, cookie, answer) = demo_ask(&demo, "203.0.113.7", &body, None).await;
        let (cookie, csrf) = (cookie.unwrap(), answer["csrf"].as_str().unwrap().to_owned());
        // The page asks again and waits for the browser; the visitor logs out meanwhile.
        let waiting = {
            let (demo, cookie, body): (Shared, _, _) = ((*demo).clone(), cookie.clone(), body.clone());
            tokio::spawn(async move { demo_ask(&demo, "203.0.113.7", &body, Some(&cookie)).await })
        };
        while started(&asked).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let (status, _, _) = request(&demo, "POST", "/api/logout", ORIGIN, "", Some((&cookie, &csrf))).await;
        assert_eq!(status, StatusCode::OK);
        opened.add_permits(1);
        // The waiting page learns the login ended and starts no other browser; the one that opened is stopped.
        let (status, set, _) = waiting.await.unwrap();
        assert_eq!((status, set), (StatusCode::UNAUTHORIZED, None));
        while !asked.lock().unwrap().iter().any(|r| r["op"] == "stop_session") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(started(&asked).len(), 1);
        assert_eq!(crate::demo::active_session(&demo, auth::key_of(&cookie)), None);
        // Its place comes back: the address starts another.
        opened.add_permits(tokio::sync::Semaphore::MAX_PERMITS - 1);
        for _ in 0..500 {
            let (_, _, answer) = demo_visit(&demo, "203.0.113.7", "en", None).await;
            if answer["demo"]["session"].is_string() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the place never came back");
    }

    #[tokio::test]
    async fn a_demo_page_in_the_visit_s_language_gets_it_back_and_one_in_another_starts_one_in_its_own() {
        let (demo, asked, _socket) = starting_demo().await;
        let (status, cookie, answer) = demo_visit(&demo, "203.0.113.7", "en", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (cookie, session) = (cookie.unwrap(), answer["demo"]["session"].clone());

        // The same page again (the frame reloaded): its visit, as it is.
        let (status, again, answer) = demo_visit(&demo, "203.0.113.7", "en", Some(&cookie)).await;
        assert_eq!((status, again, &answer["demo"]["session"]), (StatusCode::OK, None, &session));
        assert_eq!(started(&asked), [json!(["en"])], "no other browser");

        // The page in another language: that visit closes, and one in its language starts in its place.
        let (status, moved, answer) = demo_visit(&demo, "203.0.113.7", "pt-BR", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(moved.is_some_and(|new| new != cookie), "a login of its own");
        assert_ne!(answer["demo"]["session"], session);
        assert_eq!(started(&asked), [json!(["en"]), json!(["pt-BR", "en"])]);
        let stopped = asked.lock().unwrap().iter().any(|r| r["op"] == "stop_session" && r["session"] == session);
        assert!(stopped, "the first visit's browser is gone");
        let old = request(&demo, "GET", "/api/me", ORIGIN, "", Some((&cookie, ""))).await;
        assert_eq!(old.0, StatusCode::UNAUTHORIZED, "the first visit's login ended");
    }

    #[tokio::test]
    async fn a_demo_login_in_another_language_from_another_address_replaces_its_own_visit_even_with_every_place_taken()
    {
        let (demo, asked, _socket) = starting_demo().await;
        let (status, cookie, answer) = demo_visit(&demo, "203.0.113.7", "en", None).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let (cookie, session) = (cookie.unwrap(), answer["demo"]["session"].clone());
        // Every other place taken (the test app has 4).
        for other in ["192.0.2.1", "192.0.2.2", "192.0.2.3"] {
            assert_eq!(demo_visit(&demo, other, "en", None).await.0, StatusCode::OK, "{other}");
        }
        assert_eq!(demo_visit(&demo, "198.51.100.4", "en", None).await.2["code"], "demo-full");

        // The visitor's address changed (Wi-Fi to cellular), and their page's language too: their own visit, and no
        // other, closes, and the new one starts in its place once its browser is gone.
        let (status, moved, answer) = demo_visit(&demo, "198.51.100.4", "pt-BR", Some(&cookie)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert!(moved.is_some_and(|new| new != cookie), "a login of its own");
        let asked_now = asked.lock().unwrap().clone();
        let at =
            |op: &str, matches: &dyn Fn(&Value) -> bool| asked_now.iter().position(|r| r["op"] == op && matches(r));
        let stopped = at("stop_session", &|r| r["session"] == session).expect("the old visit's browser stopped");
        let replaced = at("create_session", &|r| r["languages"] == json!(["pt-BR", "en"])).expect("a new browser");
        assert!(stopped < replaced, "the old browser is gone before the new one starts");
        let stops = asked_now.iter().filter(|r| r["op"] == "stop_session").count();
        assert_eq!(stops, 1, "no other visit closed");
        assert_eq!(started(&asked).len(), 5);
        // Its place went with it: the old address holds none, and there is still none free.
        assert_eq!(demo_visit(&demo, "203.0.113.7", "en", None).await.2["code"], "demo-full");
        let old = request(&demo, "GET", "/api/me", ORIGIN, "", Some((&cookie, ""))).await;
        assert_eq!(old.0, StatusCode::UNAUTHORIZED, "the old visit's login ended");
    }

    #[tokio::test]
    async fn the_demo_has_no_second_step() {
        let demo = app::test_app(true);
        for (path, body) in
            [("/api/login/code", json!({"step": "a", "code": "123456"})), ("/api/login/passkey", json!(null))]
        {
            assert_eq!(request(&demo, "POST", path, ORIGIN, body, None).await.0, StatusCode::FORBIDDEN, "{path}");
        }
    }

    #[tokio::test]
    async fn a_page_asked_for_at_another_address_is_sent_on_to_the_admin_s_own() {
        let app = app::test_app(false);
        let get = |app: &app::TestApp, host: &str, path: &str| {
            let request = Request::get(path).header(header::HOST, host).body(Body::empty()).unwrap();
            let router = router((*app).clone());
            async move { router.oneshot(request).await.unwrap() }
        };
        for (host, path, location) in [
            ("127.0.0.1:9443", "/", "https://localhost:9443/"),
            ("localhost:9444", "/index.html?x=1", "https://localhost:9443/index.html?x=1"),
            ("203.0.113.7", "/", "https://localhost:9443/"),
            // Never anywhere else: the host and path a request names are not where it goes.
            ("evil.example", "//evil.example/x", "https://localhost:9443//evil.example/x"),
            ("localhost:9443@evil.example", "/", "https://localhost:9443/"),
        ] {
            let response = get(&app, host, path).await;
            assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT, "{host}{path}");
            assert_eq!(response.headers()[header::LOCATION], location, "{host}{path}");
        }
        // The admin's own address, however it is spelled, is served; so is the demo at any.
        for host in ["localhost:9443", "LOCALHOST:9443"] {
            assert_eq!(get(&app, host, "/").await.status(), StatusCode::NOT_FOUND, "{host}: no page in the test");
        }
        let demo = app::test_app(true);
        assert_eq!(get(&demo, "127.0.0.1:9443", "/").await.status(), StatusCode::NOT_FOUND);
        // The API is never sent on: a state change from another origin is refused instead, naming the admin's own.
        let request = Request::get("/api/status").header(header::HOST, "127.0.0.1:9443").body(Body::empty()).unwrap();
        assert_eq!(router(app.clone()).oneshot(request).await.unwrap().status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn static_files_go_compressed_when_accepted_and_hashed_ones_are_kept() {
        let app = app::test_app(false);
        let statics = &app.config.static_dir;
        std::fs::create_dir_all(statics.join("hashed")).unwrap();
        for (name, body) in [("index.html", "page"), ("hashed/index-abc.js", "script"), ("app.js", "script")] {
            std::fs::write(statics.join(name), body).unwrap();
            std::fs::write(statics.join(format!("{name}.br")), format!("br {body}")).unwrap();
        }
        let get = |path: &'static str, encoding: &'static str| {
            let request = Request::get(path)
                .header(header::HOST, "localhost:9443")
                .header(header::ACCEPT_ENCODING, encoding)
                .body(Body::empty())
                .unwrap();
            let router = router((*app).clone());
            async move {
                let response = router.oneshot(request).await.unwrap();
                let headers = response.headers().clone();
                let body = axum::body::to_bytes(response.into_body(), 1024).await.unwrap();
                (headers, String::from_utf8(body.to_vec()).unwrap())
            }
        };
        for (path, cache) in [
            ("/", "no-cache"),
            ("/app.js", "no-cache"),
            ("/hashed/index-abc.js", "public, max-age=31536000, immutable"),
        ] {
            let (headers, body) = get(path, "gzip, br").await;
            assert!(body.starts_with("br "), "{path}: {body}");
            assert_eq!(headers[header::CONTENT_ENCODING], "br", "{path}");
            assert_eq!(headers[header::VARY], "accept-encoding", "{path}");
            assert_eq!(headers[header::CACHE_CONTROL], cache, "{path}");
            let (headers, body) = get(path, "identity").await;
            assert!(!body.starts_with("br ") && headers.get(header::CONTENT_ENCODING).is_none(), "{path}: {body}");
        }
    }

    #[tokio::test]
    async fn a_directory_under_the_client_s_own_path_is_sent_on_to_its_slash_there() {
        let statics = crate::private::test_dir("statics");
        std::fs::create_dir_all(statics.join("help")).unwrap();
        std::fs::write(statics.join("help/index.html"), "help").unwrap();
        let client = static_files(&statics)
            .layer(axum::middleware::from_fn(|request, next| to_slash("/demo".into(), request, next)));
        let router = Router::new().nest_service("/demo", client);
        // An HTTP/2 request names its scheme and host in its URI.
        for (uri, location) in [
            ("/demo", "/demo/"),
            ("/demo?x=1", "/demo/?x=1"),
            ("/demo/help", "/demo/help/"),
            ("/demo/help?x=1", "/demo/help/?x=1"),
            ("https://localhost:9443/demo/help?x=1", "/demo/help/?x=1"),
        ] {
            let response = router.clone().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
            assert!(response.status().is_redirection(), "{uri}: {}", response.status());
            assert_eq!(response.headers()[header::LOCATION], location, "{uri}");
        }
    }

    #[tokio::test]
    async fn the_page_names_the_administrator_s_views_to_load_with_it_but_not_in_the_demo() {
        let page = |demo: bool, preload: Option<&'static str>| async move {
            let app = app::test_app(demo);
            let statics = &app.config.static_dir;
            std::fs::create_dir_all(statics).unwrap();
            std::fs::write(statics.join("index.html"), "page").unwrap();
            if let Some(named) = preload {
                std::fs::write(statics.join("preload"), named).unwrap();
            }
            let host = if demo { "demo.example" } else { "localhost:9443" };
            let request = Request::get("/").header(header::HOST, host).body(Body::empty()).unwrap();
            let response = router((*app).clone()).oneshot(request).await.unwrap();
            response.headers().get(header::LINK).map(|l| l.to_str().unwrap().to_owned())
        };
        let views = "<./hashed/views-5gMkIsr9.js>; rel=modulepreload";
        assert_eq!(page(false, Some("hashed/views-5gMkIsr9.js\n")).await.as_deref(), Some(views));
        assert_eq!(page(true, Some("hashed/views-5gMkIsr9.js")).await, None, "the demo's visitors never load them");
        assert_eq!(page(false, None).await, None, "a page that names none");
        for named in
            ["views.js", "hashed/../secret.js", "hashed/a b.js", "hashed/x.js>; rel=preload, <evil", "hashed/.js"]
        {
            assert_eq!(page(false, Some(named)).await, None, "{named}");
        }
    }

    #[tokio::test]
    async fn the_first_password_is_set_once_and_only_from_the_exact_origin() {
        let app = app::test_app(false);
        let enroll = json!({"password": "correct horse battery"});
        for origin in ["https://127.0.0.1:9443", "https://localhost:9444", "https://evil.example", "null"] {
            for (path, body) in [("/api/enroll", &enroll), ("/api/login", &enroll)] {
                let (status, _, body) = request(&app, "POST", path, origin, body, None).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{path} from {origin}");
                assert_eq!(
                    (&body["code"], &body["origin"]),
                    (&json!("wrong-origin"), &json!("https://localhost:9443"))
                );
            }
        }
        assert!(!app.auth.lock().unwrap().enrolled(), "none of these set it");
        let extra = json!({"password": "correct horse battery", "token": "x"});
        assert!(request(&app, "POST", "/api/enroll", ORIGIN, extra, None).await.0.is_client_error());
        let (status, _, body) = request(&app, "POST", "/api/enroll", ORIGIN, &enroll, None).await;
        assert_eq!(status, StatusCode::OK, "set at the admin's own address");
        assert!(body["csrf"].is_string(), "{body}");
        let again = json!({"password": "another long password"});
        let (status, _, body) = request(&app, "POST", "/api/enroll", ORIGIN, again, None).await;
        assert_eq!((status, &body["error"]), (StatusCode::FORBIDDEN, &json!("forbidden")), "never replaced");
        // The demo never enrolls.
        let demo = app::test_app(true);
        let (status, _, _) = request(&demo, "POST", "/api/enroll", ORIGIN, &enroll, None).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn the_login_routes_check_the_login_before_the_body() {
        let app = app::test_app(false);
        for (method, path) in [
            ("POST", "/api/demo/switch"),
            ("POST", "/api/logout"),
            ("GET", "/api/sessions"),
            ("GET", "/api/egresses"),
            ("POST", "/api/egresses"),
            ("POST", "/api/egresses/check"),
            ("POST", "/api/sessions/abc/control"),
            ("POST", "/api/sessions/abc/release"),
            ("GET", "/api/sessions/abc/stats"),
            ("GET", "/api/sessions/abc/files/abc"),
        ] {
            let status = request(&app, method, path, ORIGIN, "not json", None).await.0;
            assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        }
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let control = request(&app, "POST", "/api/sessions/abc/control", ORIGIN, "not json", Some((&cookie, &csrf)));
        assert_eq!(control.await.0, StatusCode::BAD_REQUEST, "then the body");
    }

    /// A controller on a Unix socket in `dir` that answers each `check_egress` with the next of `outcomes` (an error
    /// line when none is left), refuses every `create_session`, and stops anything; and every request it got.
    fn checking_controller(
        dir: &std::path::Path,
        outcomes: Vec<Value>,
    ) -> (crate::controller::Controller, Arc<std::sync::Mutex<Vec<Value>>>) {
        use tokio::io::AsyncWriteExt;
        let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (log, mut outcomes) = (asked.clone(), std::collections::VecDeque::from(outcomes));
        let controller = crate::controller::fake(dir.join("controller.sock"), move |request, mut stream| {
            log.lock().unwrap().push(request.clone());
            let answer = match request["op"].as_str().unwrap() {
                "check_egress" => match outcomes.pop_front() {
                    Some(outcome) => json!({"ok": true, "outcome": outcome}),
                    None => {
                        json!({"ok": false, "error": format!("refused: 4 {}; try again shortly", egress::check::CHECKS_BUSY)})
                    }
                },
                "create_session" => json!({"ok": false, "error": "refused in this test"}),
                _ => json!({"ok": true}),
            };
            async move { stream.get_mut().write_all(format!("{answer}\n").as_bytes()).await.unwrap() }
        });
        (controller, asked)
    }

    fn passed(country: &str) -> Value {
        json!({"ok": true, "latency_ms": 321, "ip": "203.0.113.9", "country": country})
    }

    fn failed() -> Value {
        json!({"ok": false, "reason": "auth", "detail": "the proxy refused the user name or password"})
    }

    #[tokio::test]
    async fn an_egress_is_saved_only_once_its_check_passed_and_is_listed_without_its_credentials() {
        let socket = crate::private::test_dir("api-egress");
        let (controller, asked) = checking_controller(&socket, vec![failed(), passed("BR"), passed("DE")]);
        let app = app::test_app_with(false, controller);
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let login = Some((cookie.as_str(), csrf.as_str()));
        let new = json!({"name": "home", "proxy": "http://user-{session}:hunter2@proxy.example.net:8080"});
        let (status, headers, refused) = request(&app, "POST", "/api/egresses", ORIGIN, new.clone(), login).await;
        assert_eq!(
            (status, &refused["code"], &headers[header::CACHE_CONTROL]),
            (StatusCode::UNPROCESSABLE_ENTITY, &json!("proxy-check-auth"), &HeaderValue::from_static("no-store"))
        );
        assert_eq!(refused["detail"], "the proxy refused the user name or password");
        assert_eq!(request(&app, "GET", "/api/egresses", ORIGIN, "", login).await.2["egresses"], json!([]));
        let (status, _, made) = request(&app, "POST", "/api/egresses", ORIGIN, new, login).await;
        assert_eq!(status, StatusCode::OK, "{made}");
        assert_eq!(
            (&made["country"], &made["country_name"], &made["latency_ms"]),
            (&json!("BR"), &json!("Brazil"), &json!(321))
        );
        assert_eq!((&made["timezone"], &made["languages"][0]), (&json!("America/Sao_Paulo"), &json!("pt-BR")));
        // The check was of the upstream a session would use: its placeholder filled with a session-like id.
        let checked = asked.lock().unwrap()[1]["upstream"]["username"].as_str().unwrap().to_owned();
        assert!(checked.starts_with("user-") && checked.len() == 17 && !checked.contains('{'), "{checked}");
        let (_, headers, listed) = request(&app, "GET", "/api/egresses", ORIGIN, "", login).await;
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        let shown = listed.to_string();
        assert!(!shown.contains("hunter2") && !shown.contains("user-"), "{shown}");
        assert_eq!((&listed["egresses"][0]["has_user"], &listed["egresses"][0]["in_use"]), (&json!(true), &json!(0)));
        // Stated place wins over the suggestion; a field given as null is refused.
        let id = made["id"].as_str().unwrap().to_owned();
        let path = format!("/api/egresses/{id}");
        let (status, _, changed) = request(
            &app,
            "PATCH",
            &path,
            ORIGIN,
            json!({"proxy": "socks5://u:pw@proxy.example.net:1080", "timezone": "UTC"}),
            login,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{changed}");
        assert_eq!(
            (&changed["scheme"], &changed["country"], &changed["timezone"], &changed["languages"][0]),
            (&json!("socks5"), &json!("DE"), &json!("UTC"), &json!("de-DE"))
        );
        let (status, _, _) = request(&app, "PATCH", &path, ORIGIN, json!({"proxy": null}), login).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        // No check left in the fake: the controller is busy, and the proxy stays as it was.
        let (status, headers, _) =
            request(&app, "PATCH", &path, ORIGIN, json!({"proxy": "http://other.example:3128"}), login).await;
        assert_eq!(
            (status, &headers[header::RETRY_AFTER]),
            (StatusCode::SERVICE_UNAVAILABLE, &HeaderValue::from_static("2"))
        );
        assert_eq!(request(&app, "GET", "/api/egresses", ORIGIN, "", login).await.2["egresses"][0]["scheme"], "socks5");
        let (status, _, refused) = request(
            &app,
            "POST",
            "/api/egresses",
            ORIGIN,
            json!({"name": "x", "proxy": "ftp://hunter2@p.example:21"}),
            login,
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(!refused.to_string().contains("hunter2"), "{refused}");
        let options = request(&app, "GET", "/api/egresses/options", ORIGIN, "", login).await.2;
        assert!(options["timezones"].as_array().unwrap().contains(&json!("Europe/Berlin")));
        assert_eq!(options["languages"][0], json!({"tag": "en-US", "name": "English (United States)"}));
    }

    #[tokio::test]
    async fn a_check_answers_what_it_found_and_saves_nothing() {
        let socket = crate::private::test_dir("api-egress");
        let (controller, _) = checking_controller(&socket, vec![passed("BR"), failed(), passed("NL")]);
        let app = app::test_app_with(false, controller);
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let login = Some((cookie.as_str(), csrf.as_str()));
        let draft = json!({"proxy": "http://u:pw@proxy.example.net:8080"});
        let (status, _, found) = request(&app, "POST", "/api/egresses/check", ORIGIN, draft.clone(), login).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            found["exit"],
            json!({"ip": "203.0.113.9", "country": "BR", "country_name": "Brazil", "region": null, "city": null})
        );
        assert_eq!(found["suggested"]["timezone"], "America/Sao_Paulo");
        let (status, _, found) = request(&app, "POST", "/api/egresses/check", ORIGIN, draft, login).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            (&found["ok"], &found["code"], &found["detail"]),
            (&json!(false), &json!("proxy-check-auth"), &json!("the proxy refused the user name or password"))
        );
        assert_eq!(request(&app, "GET", "/api/egresses", ORIGIN, "", login).await.2["egresses"], json!([]));
        assert_eq!(
            request(&app, "POST", "/api/egresses/0123456789abcdef/check", ORIGIN, "", login).await.0,
            StatusCode::NOT_FOUND
        );
        // From another origin, or without the CSRF token, a check is refused before it runs.
        let draft = json!({"proxy": "http://proxy.example.net:8080"});
        let (status, _, _) =
            request(&app, "POST", "/api/egresses/check", "https://evil.example", draft.clone(), login).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
        let (status, _, _) =
            request(&app, "POST", "/api/egresses/check", ORIGIN, draft, Some((&cookie, "wrong"))).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn a_start_through_an_egress_checks_its_very_upstream_first_and_a_held_egress_is_never_deleted() {
        let socket = crate::private::test_dir("api-egress");
        let (controller, asked) = checking_controller(&socket, vec![passed("BR"), failed(), passed("BR")]);
        let app = app::test_app_with(false, controller);
        std::fs::create_dir_all(&app.config.streams_dir).unwrap();
        let (cookie, csrf) = app.auth.lock().unwrap().open_login();
        let login = Some((cookie.as_str(), csrf.as_str()));
        let new = json!({"name": "home", "proxy": "http://user-{session}:pw@proxy.example.net:8080"});
        let id = request(&app, "POST", "/api/egresses", ORIGIN, new, login).await.2["id"].as_str().unwrap().to_owned();
        let start = json!({"url": "https://a.test/", "egress": id});
        let (status, _, refused) = request(&app, "POST", "/api/sessions", ORIGIN, start.clone(), login).await;
        assert_eq!(status, StatusCode::FAILED_DEPENDENCY, "{refused}");
        assert_eq!(
            (&refused["code"], &refused["detail"]),
            (&json!("proxy-check-auth"), &json!("the proxy refused the user name or password"))
        );
        let ops = |asked: &Arc<std::sync::Mutex<Vec<Value>>>| {
            asked.lock().unwrap().iter().map(|r| r["op"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
        };
        assert_eq!(ops(&asked), ["check_egress", "check_egress"], "no session container was asked for");
        assert_eq!(
            request(&app, "GET", "/api/egresses", ORIGIN, "", login).await.2["egresses"][0]["in_use"],
            0,
            "given back"
        );
        // A pass: the session is asked for with the very upstream that was checked (the fake refuses it).
        let (status, _, _) = request(&app, "POST", "/api/sessions", ORIGIN, start, login).await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        let requests = asked.lock().unwrap().clone();
        let (checked, created) = (&requests[2], &requests[3]);
        assert_eq!((checked["op"].as_str(), created["op"].as_str()), (Some("check_egress"), Some("create_session")));
        let session = created["session"].as_str().unwrap();
        assert_eq!(checked["upstream"], created["egress"]);
        assert_eq!(created["egress"]["username"], format!("user-{session}"));
        assert_eq!(created["timezone"], "America/Sao_Paulo");
        // Its screen: the least while nobody watches, and up to the installation's maximum.
        assert_eq!((&created["idle_fps"], &created["max_fps"]), (&json!(5), &json!(60)));
        // A start that says its rates carries them; one outside what the installation takes starts nothing.
        let own = json!({"url": "https://a.test/", "idle_fps": 10, "max_fps": 15});
        assert_eq!(request(&app, "POST", "/api/sessions", ORIGIN, own, login).await.0, StatusCode::BAD_GATEWAY);
        let creations =
            || asked.lock().unwrap().iter().filter(|r| r["op"] == "create_session").cloned().collect::<Vec<_>>();
        let created = creations().pop().unwrap();
        assert_eq!((&created["idle_fps"], &created["max_fps"]), (&json!(10), &json!(60)));
        let asked_before = creations().len();
        for rates in [json!({"max_fps": 61}), json!({"idle_fps": 4}), json!({"idle_fps": 31}), json!({"max_fps": 286})]
        {
            let mut start = json!({"url": "https://a.test/"});
            start.as_object_mut().unwrap().extend(rates.as_object().unwrap().clone());
            let (status, _, refused) = request(&app, "POST", "/api/sessions", ORIGIN, start, login).await;
            assert_eq!((status, &refused["code"]), (StatusCode::BAD_REQUEST, &json!("bad-request")), "{rates}");
        }
        assert_eq!(creations().len(), asked_before, "the controller was asked for no session");
        let fps = request(&app, "GET", "/api/me", ORIGIN, "", login).await.2["fps"].clone();
        let cdp = json!({"idle": 60, "watch": 60});
        assert_eq!(fps, json!({"min": 5, "max": 60, "idle_max": 60, "idle": 5, "watch": 30, "cdp": cdp}));
        // An unknown egress starts nothing.
        let unknown = json!({"url": "https://a.test/", "egress": "0123456789abcdef"});
        assert_eq!(request(&app, "POST", "/api/sessions", ORIGIN, unknown, login).await.0, StatusCode::BAD_REQUEST);
        // Held by a starting or running session, it is not deleted.
        app.egresses.lock().unwrap().reserve(&id, false, "0123456789ab").unwrap();
        let path = format!("/api/egresses/{id}");
        let (status, _, refused) = request(&app, "DELETE", &path, ORIGIN, "", login).await;
        assert_eq!((status, &refused["sessions"]), (StatusCode::CONFLICT, &json!(["0123456789ab"])));
        app.egresses.lock().unwrap().release("0123456789ab");
        assert_eq!(request(&app, "DELETE", &path, ORIGIN, "", login).await.0, StatusCode::OK);
    }
}
