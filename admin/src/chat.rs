//! Chats: a person's own coding agent beside one of their sessions, on a terminal over the screen. A chat runs one
//! program, Claude Code, Codex, Antigravity (`agy`) or Muse Code (`muse`), as its vendor's own installer puts it,
//! unmodified, in the home of an account the administrator named; signing in happens there, by the program's own flow,
//! and what it keeps of that stays in that home, which the admin never reads. Several accounts of each program may
//! exist, and a person picks one for a session. Never in the demo.
//!
//! What the program gets of the session is the MCP socket the admin serves for that chat alone (see `local`): the
//! principal [`Owner::Chat`] reaches that one session, needing no token and no saved session's allow-list, and starts,
//! stops and lists nothing else. Its calls obey what every agent's do while a person holds control, and its results
//! are redacted as every agent's are. Once the administrator turns its collaboration on, it also sends messages and
//! files to the other chats that collaborate, and nothing else of their sessions (see `collab`).
//!
//! The controller runs the program in a container of its own, with no network but its own proxy (see docs/topology.md),
//! on a terminal that outlives every viewer. A session has one chat at most and stopping it ends that chat. An account may
//! be open in any number of sessions at once, each chat reaching its own: they share its home as terminals on one machine
//! do, and its programs are made for that. Each works in a place of its own in that home, its saved session's or else its
//! session's, and opens the conversation it last had there. A restart of the admin ends them; a session that starts
//! again after it (see `resume`) opens the chat it had again, in the same place, so on the same conversation.
//!
//! `chat-accounts.json` in the state directory lists the accounts (mode 0600, replaced atomically): names and programs.
//! Removing one removes its home.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path as UrlPath, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::api::{Administrator, Shared, coded, error, no_session};
use crate::app::{App, Owner, Session};
use crate::auth::{LoginKey, unix_now};
use crate::coded::{Code, Coded};

const FILE: &str = "chat-accounts.json";
/// Accounts at once.
const MAX_ACCOUNTS: usize = 32;
/// The MCP socket's name in the chat's directory; the runner image's `runner-mcp` connects to it.
const SOCKET: &str = "mcp.sock";
/// The socket of its files' URLs (see `agent_files::through_chat`); the runner's `runner-start` forwards to it.
const FILE_SOCKET: &str = "files.sock";
/// How often a terminal looks at whether its login is still live.
const LOGIN_EVERY: Duration = Duration::from_secs(5);
/// The largest message a terminal takes from a viewer: a paste.
const MAX_INPUT: usize = 1024 * 1024;
/// How many times a terminal whose stream ended looks for its program's container to have stopped, half a second apart.
const PROGRAM_END_LOOKS: u32 = 10;
/// How often a chat's program is looked at, for one that ended with no terminal open.
const REAP_EVERY: Duration = Duration::from_secs(30);
/// How long a write to a viewer or to the terminal may wait: past it, that viewer is gone.
const WRITE_WITHIN: Duration = crate::deadline::WRITE;
/// Where the pictures pasted into a terminal go (see [`picture`]): in the chat's directory, which its program reads at
/// `/run/chat/mcp` (the controller's `RUNNER_MCP_DIR`).
const PICTURES: &str = "pictures";
const PICTURES_IN_RUNNER: &str = "/run/chat/mcp/pictures";
/// The largest picture pasted (the page makes a larger one smaller first), how many each chat keeps, and what every
/// chat's together may take of the streams volume, which is 16 MiB for every session's sockets too: the oldest of a
/// chat's own go to make room for its next, and the chat's directory goes when the chat ends.
pub const MAX_PICTURE: usize = 5_000_000;
const KEPT_PICTURES: usize = 32;
const PICTURES_ROOM: u64 = 8 * 1024 * 1024;
/// Pictures read at once: each is held whole in memory until it is written. One more is refused at once rather than
/// left waiting, since its body's time to arrive runs from its request (see `server::body_deadline`).
static PICTURE_TURN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
/// Orders the pictures of one millisecond.
static PICTURE_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// How a terminal ends, as its socket's close code says: the program ended, or another terminal took its place.
const CLOSE_ENDED: u16 = 4000;
const CLOSE_REPLACED: u16 = 4001;

/// The program a chat runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Product {
    Claude,
    Codex,
    /// Google's Antigravity CLI, by its command's name.
    Agy,
    /// Meta's Muse Code, by its command's name.
    Muse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub product: Product,
    pub created: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored {
    accounts: Vec<Account>,
}

pub struct Accounts {
    file: PathBuf,
    list: Vec<Account>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    BadName,
    TooMany,
    Unsaved(String),
}

impl Accounts {
    pub fn empty(state_dir: &Path) -> Accounts {
        Accounts { file: state_dir.join(FILE), list: Vec::new() }
    }

    /// The accounts on file; a file that cannot be read whole is refused: starting without it would orphan their homes.
    pub fn load(state_dir: &Path) -> Result<Accounts, String> {
        let mut accounts = Accounts::empty(state_dir);
        if let Some(bytes) = crate::private::read(&accounts.file)? {
            let stored: Stored = crate::private::json(&accounts.file, &bytes)?;
            accounts.list = stored.accounts;
        }
        Ok(accounts)
    }

    fn save(&self) -> Result<(), String> {
        let stored = Stored { accounts: self.list.clone() };
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?;
        crate::private::installed(crate::private::replace(&self.file, &bytes))
            .map(|_| ())
            .map_err(|why| why.to_string())
    }

    pub fn list(&self) -> &[Account] {
        &self.list
    }

    pub fn get(&self, id: &str) -> Option<&Account> {
        self.list.iter().find(|a| a.id == id)
    }

    pub fn create(&mut self, name: &str, product: Product) -> Result<Account, Refused> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > crate::tokens::MAX_NAME || name.chars().any(char::is_control) {
            return Err(Refused::BadName);
        }
        if self.list.len() >= MAX_ACCOUNTS {
            return Err(Refused::TooMany);
        }
        let id = loop {
            let id = format!("{:016x}", rand::random::<u64>());
            if self.get(&id).is_none() {
                break id;
            }
        };
        let account = Account { id, name: name.to_owned(), product, created: unix_now() };
        self.list.push(account.clone());
        if let Err(why) = self.save() {
            self.list.pop();
            return Err(Refused::Unsaved(why));
        }
        Ok(account)
    }

    /// Forgets an account; false when it could not be written, and then it stays.
    fn remove(&mut self, id: &str) -> Result<(), String> {
        let before = self.list.clone();
        self.list.retain(|a| a.id != id);
        self.save().inspect_err(|_| self.list = before)
    }
}

/// A session's chat, while it runs.
pub struct Chat {
    pub account: Account,
    /// This chat among the session's: calls an earlier one left waiting never act as this one.
    generation: u64,
    /// The latest terminal opened on it: an earlier one, replaced, says so as it ends.
    terminal: u64,
    /// Serves its sockets.
    serving: Option<tokio::task::AbortHandle>,
    /// Whether it collaborates with the other chats that do (see `collab`): off as it starts, the administrator's to
    /// turn on.
    pub collaborate: bool,
    /// How many times its collaboration was turned on: a message begun before it was turned off goes no further, even
    /// once it is turned on again.
    pub turned_on: u64,
    /// Held while a message to it is delivered, so two never mix in its terminal.
    pub delivering: Arc<tokio::sync::Mutex<()>>,
}

impl Chat {
    /// Which chat of the session this is, as the page names it when it pastes a picture into it (see [`picture`]).
    fn opened(&self) -> String {
        format!("{:016x}", self.generation)
    }

    /// As the page reads it.
    pub fn shown(&self) -> Value {
        json!({
            "account": self.account.id,
            "name": self.account.name,
            "product": self.account.product,
            "opened": self.opened(),
            "collaborate": self.collaborate,
        })
    }

    /// Turns its collaboration on or off, counting each time it is turned on.
    pub fn set_collaborate(&mut self, on: bool) {
        if on && !self.collaborate {
            self.turned_on += 1;
        }
        self.collaborate = on;
    }

    /// Its account, its delivery's turn, its generation and how many times its collaboration was turned on, when it is
    /// the chat `generation` names (any, for none), collaborates, and has not been turned off since the `turned_on`th
    /// time (any, for none).
    pub fn collaborating(
        &self,
        generation: Option<u64>,
        turned_on: Option<u64>,
    ) -> Option<(Account, Arc<tokio::sync::Mutex<()>>, u64, u64)> {
        let this = generation.is_none_or(|g| g == self.generation) && turned_on.is_none_or(|t| t == self.turned_on);
        (this && self.collaborate)
            .then(|| (self.account.clone(), self.delivering.clone(), self.generation, self.turned_on))
    }
}

impl Drop for Chat {
    fn drop(&mut self) {
        if let Some(serving) = &self.serving {
            serving.abort();
        }
    }
}

/// The principal of `session`'s chat.
pub fn owner(session: &Session) -> Option<Owner> {
    let generation = session.chat.lock().unwrap().as_ref()?.generation;
    Some(Owner::Chat(session.id.as_bytes().try_into().ok()?, generation))
}

/// Where the admin keeps `session`'s chat's socket: the directory the runner mounts read-only.
fn directory(app: &App, session: &str) -> PathBuf {
    app.config.streams_dir.join(format!("chat-{session}"))
}

/// Makes the chat's directory and binds its sockets, its MCP socket and its file socket, for the runner's uid to connect
/// to and no one else.
fn bind(dir: &Path) -> Result<(tokio::net::UnixListener, tokio::net::UnixListener), String> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750)).map_err(|e| e.to_string())?;
    let socket = |name: &str| {
        let path = dir.join(name);
        let listener = tokio::net::UnixListener::bind(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).map_err(|e| e.to_string())?;
        Ok::<_, String>(listener)
    };
    Ok((socket(SOCKET)?, socket(FILE_SOCKET)?))
}

fn busy(why: &str) -> Response {
    error(StatusCode::CONFLICT, Code::ChatBusy, why)
}

/// The sessions whose chat runs on this account.
fn sessions_on(app: &Shared, account: &Account) -> Vec<String> {
    let sessions = app.sessions.lock().unwrap();
    let using =
        sessions.values().filter(|s| s.chat.lock().unwrap().as_ref().is_some_and(|c| c.account.id == account.id));
    using.map(|s| s.id.clone()).collect()
}

fn described(app: &Shared, account: &Account) -> Value {
    let sessions = sessions_on(app, account);
    json!({"id": account.id, "name": account.name, "product": account.product, "sessions": sessions})
}

pub async fn list(State(app): State<Shared>, _: Administrator) -> Response {
    let accounts: Vec<Account> = app.chat_accounts.lock().unwrap().list().to_vec();
    Json(json!({"accounts": accounts.iter().map(|a| described(&app, a)).collect::<Vec<_>>()})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewAccount {
    name: String,
    product: Product,
}

pub async fn create(State(app): State<Shared>, _: Administrator, Json(body): Json<NewAccount>) -> Response {
    let created = app.chat_accounts.lock().unwrap().create(&body.name, body.product);
    match created {
        Ok(account) => {
            tracing::info!(account = account.id, "chat account created");
            Json(described(&app, &account)).into_response()
        }
        Err(Refused::BadName) => {
            let why = format!("name it in 1 to {} characters", crate::tokens::MAX_NAME);
            coded(StatusCode::BAD_REQUEST, Coded::new(Code::TokenName, why).with("max", crate::tokens::MAX_NAME))
        }
        Err(Refused::TooMany) => {
            error(StatusCode::CONFLICT, Code::TooManyChatAccounts, format!("at most {MAX_ACCOUNTS} accounts"))
        }
        Err(Refused::Unsaved(why)) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerUnsaved, why),
    }
}

/// Removes an account and its home: the program, its login and its conversations. Not while a chat uses it.
pub async fn remove(State(app): State<Shared>, _: Administrator, UrlPath(id): UrlPath<String>) -> Response {
    let Some(account) = app.chat_accounts.lock().unwrap().get(&id).cloned() else {
        return error(StatusCode::NOT_FOUND, Code::NoChatAccount, "no such account");
    };
    let _changing = app.chat_changes.lock().await;
    if !sessions_on(&app, &account).is_empty() {
        return busy("a chat is using this account");
    }
    if let Err(why) = app.controller.account_remove(&id).await {
        return error(StatusCode::BAD_GATEWAY, Code::ChatFailed, why);
    }
    match app.chat_accounts.lock().unwrap().remove(&id) {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(why) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ServerUnsaved, why),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartChat {
    account: String,
}

/// Starts a chat beside the session, with the account picked. A chat whose program ended with no terminal open counts
/// for nothing: found so, it goes first.
pub async fn start(
    State(app): State<Shared>,
    _: Administrator,
    UrlPath(id): UrlPath<String>,
    Json(body): Json<StartChat>,
) -> Response {
    match open(&app, &id, &body.account).await {
        Ok(chat) => Json(json!({"chat": chat})).into_response(),
        Err((status, why)) => coded(status, why),
    }
}

/// Starts a chat beside `session` with the account `account`: what the administrator's page asks for, and what a
/// session that starts again does for the chat it had when the admin was stopped (see `resume`). Its program opens the
/// conversation it last had in the session's place (see `Session::place`).
pub async fn open(app: &Shared, session: &str, account: &str) -> Result<Value, (StatusCode, Coded)> {
    let _changing = app.chat_changes.lock().await;
    let refused = |status: StatusCode, code: Code, why: &str| (status, Coded::new(code, why));
    let gone = || refused(StatusCode::NOT_FOUND, Code::NoSession, "no such session");
    let busy = || refused(StatusCode::CONFLICT, Code::ChatBusy, "this session has a chat");
    let Some(session) = app.session_for(Owner::Admin, session) else { return Err(gone()) };
    let session = &session;
    let Some(account) = app.chat_accounts.lock().unwrap().get(account).cloned() else {
        return Err(refused(StatusCode::NOT_FOUND, Code::NoChatAccount, "no such account"));
    };
    if session.chat.lock().unwrap().is_some() {
        if runner_running(app, &session.id).await != Some(false) {
            return Err(busy());
        }
        if let Err(why) = end_chat(app, session).await {
            return Err((StatusCode::BAD_GATEWAY, Coded::new(Code::ChatFailed, why)));
        }
    }
    let product = account.product;
    // The chat as the page reads it, as it was made here: what the start answers.
    let shown = {
        let mut chat = session.chat.lock().unwrap();
        if chat.is_some() {
            return Err(busy());
        }
        // A passkey in the page is the token's that started the session, which a chat beside it could use: none
        // starts until it is out. Decided under the chat's lock, which an agent reserving a passkey takes after its
        // reservation, so one of the two always sees the other.
        if session.agent.passkey.busy() || session.agent.passkey.unconfirmed() {
            return Err(refused(
                StatusCode::CONFLICT,
                Code::ChatBusy,
                "a passkey is in this session's page; start the chat once it is out",
            ));
        }
        let made = Chat {
            account: account.clone(),
            generation: rand::random(),
            terminal: 0,
            serving: None,
            collaborate: false,
            turned_on: 0,
            delivering: Arc::default(),
        };
        let shown = made.shown();
        *chat = Some(made);
        shown
    };
    let dir = directory(app, &session.id);
    let (listener, files) = match bind(&dir) {
        Ok(listeners) => listeners,
        Err(why) => {
            *session.chat.lock().unwrap() = None;
            return Err((StatusCode::INTERNAL_SERVER_ERROR, Coded::new(Code::ChatFailed, why)));
        }
    };
    // Gone already when the session stopped meanwhile.
    let Some(who) = owner(session) else { return Err(gone()) };
    let generation = session.chat.lock().unwrap().as_ref().map_or(0, |chat| chat.generation);
    if let Owner::Chat(id, generation) = who {
        app.chats_running.lock().unwrap().insert(id, (generation, account.name.clone()));
    }
    let (served, files_served, watched) = (app.clone(), app.clone(), app.clone());
    let watching = session.clone();
    let serving = tokio::spawn(async move {
        tokio::select! {
            () = crate::local::serve_chat(listener, served, who) => {}
            () = crate::local::serve_chat_files(files, files_served, who) => {}
            () = reap_when_ended(watched, watching, generation) => {}
        }
    });
    if let Some(chat) = session.chat.lock().unwrap().as_mut() {
        chat.serving = Some(serving.abort_handle());
    }
    // A saved session's chat goes on with the conversation it had there in an earlier run; another's, with the one of
    // this run, or of the run it was before the admin was stopped under it.
    // Every other account: what each has of this place is brought to where this chat finds it, before it starts.
    let others: Vec<String> =
        app.chat_accounts.lock().unwrap().list().iter().map(|a| a.id.clone()).filter(|id| *id != account.id).collect();
    if let Err(why) = app.controller.chat_start(&session.id, &account.id, product, session.place(), &others).await {
        // Its answer may be what was lost: the session is free only once nothing of it can be running. Otherwise it stays
        // taken, for the reaper or a stop to end.
        if app.controller.chat_stop(&session.id).await.is_ok() {
            forget(app, session);
        }
        session.agent.timeline.touch();
        tracing::warn!(session = %session.id, %why, "a chat did not start");
        return Err((StatusCode::BAD_GATEWAY, Coded::new(Code::ChatFailed, why)));
    }
    tracing::info!(session = %session.id, account = account.id, "chat started");
    session.agent.timeline.touch();
    Ok(shown)
}

pub async fn stop(State(app): State<Shared>, _: Administrator, UrlPath(id): UrlPath<String>) -> Response {
    let Some(session) = app.session_for(Owner::Admin, &id) else { return no_session() };
    match stop_chat(&app, &session, None).await {
        Ok(()) => Json(json!({"ok": true})).into_response(),
        Err(why) => error(StatusCode::BAD_GATEWAY, Code::ChatFailed, why),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Collaborate {
    /// The chat the page shows (`opened`, see `Chat::shown`): another that took its place since is left as it is.
    chat: String,
    on: bool,
}

/// Turns the session's chat's collaboration with the other chats that collaborate on or off (see `collab`): at once for
/// what it sends and what it is sent, and until the chat ends.
pub async fn collaborate(
    State(app): State<Shared>,
    _: Administrator,
    UrlPath(id): UrlPath<String>,
    Json(Collaborate { chat: opened, on }): Json<Collaborate>,
) -> Response {
    let Some(session) = app.session_for(Owner::Admin, &id) else { return no_session() };
    let mut chat = session.chat.lock().unwrap();
    let changed = chat.as_mut().filter(|chat| chat.opened() == opened).map(|chat| chat.set_collaborate(on));
    drop(chat);
    if changed.is_none() {
        return error(StatusCode::NOT_FOUND, Code::NoChat, "this session has no chat");
    }
    tracing::info!(session = %session.id, on, "chat collaboration changed");
    session.agent.timeline.touch();
    Json(json!({"collaborate": on})).into_response()
}

/// How long a request written in the page waits for its turn among the messages to its chat.
const SAY_TURN: Duration = Duration::from_secs(10);

/// A request written in the page's box under the terminal (see Chat.svelte), for the chat the page shows.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Typed {
    chat: String,
    text: String,
}

/// Types a request the administrator wrote in the page into the session's chat's program, as a message from another chat
/// is (see `collab::type_into`): out of tmux's history, as a paste, then Enter, once its program runs. Answers once it
/// was, so the page keeps what was written until then. Only into the chat the page shows, while it runs.
pub async fn say(
    State(app): State<Shared>,
    _: Administrator,
    UrlPath(id): UrlPath<String>,
    Json(Typed { chat: opened, text }): Json<Typed>,
) -> Response {
    let Some(session) = app.session_for(Owner::Admin, &id) else { return no_session() };
    if text.trim().is_empty() || text.len() > crate::collab::MAX_TYPED {
        let why = format!("write 1 to {} bytes", crate::collab::MAX_TYPED);
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, why);
    }
    let found = session
        .chat
        .lock()
        .unwrap()
        .as_ref()
        .filter(|chat| chat.opened() == opened)
        .map(|chat| (chat.generation, chat.delivering.clone()));
    let Some((generation, delivering)) = found else {
        return error(StatusCode::NOT_FOUND, Code::NoChat, "this session has no such chat");
    };
    // In turn with every other message to this chat (see `collab`), so two never mix in its terminal; a turn not had
    // soon (another chat's files being carried) is a refusal, nothing typed, rather than a wait the page cannot see.
    let Ok(turn) = tokio::time::timeout(SAY_TURN, delivering.lock_owned()).await else {
        return busy("another message is being typed into this chat; send it again in a moment");
    };
    // Its own task, holding that turn: a request the page gave up on still holds it until it was typed or failed.
    let typed = tokio::spawn(async move {
        let _turn = turn;
        let still = || {
            let same = session.chat.lock().unwrap().as_ref().is_some_and(|chat| chat.generation == generation);
            if same && !*session.ended.borrow() { Ok(()) } else { Err("the chat ended".to_owned()) }
        };
        crate::collab::type_into(&app, &session.id, &text, &still).await
    });
    match typed.await {
        Ok(Ok(())) => Json(json!({"ok": true})).into_response(),
        Ok(Err(why)) => error(StatusCode::BAD_GATEWAY, Code::ChatFailed, why),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ChatFailed, "the request was not typed"),
    }
}

/// What the session's folder takes on disk (`bytes`, with its chats' conversations): every account's chat in the session
/// works in that one folder (its saved session's, in each run of it), which stays when the chat and the session end. And
/// what the chat's account's home takes besides (`account_bytes`), shared by every session it chats in. Counted by the
/// chat's own runner, so only while a chat runs; each is null when its count took too long to tell.
pub async fn folder(State(app): State<Shared>, _: Administrator, UrlPath(id): UrlPath<String>) -> Response {
    let Some(session) = app.session_for(Owner::Admin, &id) else { return no_session() };
    if session.chat.lock().unwrap().is_none() {
        return error(StatusCode::NOT_FOUND, Code::NoChat, "this session has no chat");
    }
    match app.controller.chat_usage(&session.id).await {
        Ok((bytes, account_bytes)) => Json(json!({"bytes": bytes, "account_bytes": account_bytes})).into_response(),
        // A chat whose program just ended, which the reaper has yet to notice, is no chat.
        Err(_) if runner_running(&app, &session.id).await == Some(false) => {
            error(StatusCode::NOT_FOUND, Code::NoChat, "this session has no chat")
        }
        Err(why) => error(StatusCode::BAD_GATEWAY, Code::ChatFailed, why),
    }
}

/// Which chat a picture was pasted into: the one the page named (`opened`, see `Chat::shown`).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pasted {
    chat: String,
}

/// A picture pasted into the session's chat's terminal (PNG, JPEG, GIF or WebP, by its bytes): kept in the chat's
/// directory, readable by its program alone (`0640`, the streams group's), and its path there in the answer, for the
/// page to paste as text: Claude Code and Codex take a picture's path pasted as the picture itself, and any program can
/// read it. Only into the chat it was pasted into (`account`), while no chat starts or ends; until that chat ends, the
/// latest [`KEPT_PICTURES`] of them within [`PICTURES_ROOM`].
pub async fn picture(
    State(app): State<Shared>,
    _: Administrator,
    UrlPath(id): UrlPath<String>,
    axum::extract::Query(Pasted { chat: opened }): axum::extract::Query<Pasted>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let Some(session) = app.session_for(Owner::Admin, &id) else { return no_session() };
    // The chat it was pasted into, the one the page named: once it ended, even the same account's next gets nothing.
    let chat_of = move |session: &Session| {
        session.chat.lock().unwrap().as_ref().filter(|chat| chat.opened() == opened).map(|chat| chat.generation)
    };
    let Some(generation) = chat_of(&session) else {
        return error(StatusCode::NOT_FOUND, Code::NoChat, "the chat it was pasted into is not open");
    };
    // One that says it is larger than a picture may be is refused before it takes a turn it would hold to its end.
    let declared = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    if declared.is_some_and(|length| length > MAX_PICTURE as u64) {
        return error(StatusCode::PAYLOAD_TOO_LARGE, Code::BadRequest, "a picture is 5 MB at most");
    }
    let Ok(turn) = PICTURE_TURN.try_acquire() else {
        return error(StatusCode::SERVICE_UNAVAILABLE, Code::ChatFailed, "other pictures are still on their way");
    };
    let bytes = match http_body_util::BodyExt::collect(http_body_util::Limited::new(body, MAX_PICTURE)).await {
        Ok(collected) => collected.to_bytes(),
        Err(why) if why.downcast_ref::<http_body_util::LengthLimitError>().is_some() => {
            return error(StatusCode::PAYLOAD_TOO_LARGE, Code::BadRequest, "a picture is 5 MB at most");
        }
        Err(why) => return error(StatusCode::BAD_REQUEST, Code::BadRequest, why),
    };
    let Some(kind) = picture_kind(&bytes) else {
        return error(StatusCode::BAD_REQUEST, Code::BadRequest, "not a PNG, JPEG, GIF or WebP picture");
    };
    // Written in a task of its own, which keeps its turn and the chats' lock to its end even when the request goes.
    let writing = tokio::spawn(async move {
        let _turn = turn;
        let _changing = app.chat_changes.lock().await;
        if chat_of(&session) != Some(generation) {
            return Err((StatusCode::NOT_FOUND, Code::NoChat, "the chat it was pasted into ended".to_owned()));
        }
        let (streams, dir) = (app.config.streams_dir.clone(), directory(&app, &session.id).join(PICTURES));
        match tokio::task::spawn_blocking(move || keep_picture(&streams, &dir, kind, &bytes)).await {
            Ok(Ok(Some(name))) => Ok(name),
            Ok(Ok(None)) => Err((
                StatusCode::INSUFFICIENT_STORAGE,
                Code::ChatFailed,
                "the other chats' pictures take the room".to_owned(),
            )),
            Ok(Err(why)) => Err((StatusCode::INTERNAL_SERVER_ERROR, Code::ChatFailed, why)),
            Err(why) => Err((StatusCode::INTERNAL_SERVER_ERROR, Code::ChatFailed, why.to_string())),
        }
    });
    match writing.await {
        Ok(Ok(name)) => Json(json!({"path": format!("{PICTURES_IN_RUNNER}/{name}")})).into_response(),
        Ok(Err((status, code, why))) => error(status, code, why),
        Err(why) => error(StatusCode::INTERNAL_SERVER_ERROR, Code::ChatFailed, why),
    }
}

/// The file name extension of a picture, by its first bytes.
fn picture_kind(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

/// The pictures in `dir`, oldest first, with their sizes.
fn pictures_in(dir: &Path) -> Vec<(String, u64)> {
    let mut pictures: Vec<(String, u64)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let entry = entry.ok()?;
            Some((entry.file_name().into_string().ok()?, entry.metadata().ok()?.len()))
        })
        .collect();
    pictures.sort();
    pictures
}

/// Writes a picture in `dir` (made once, in the chat's directory under `streams`: never again once the chat ended and
/// took it), then lets the oldest others there go, beyond [`KEPT_PICTURES`] or past [`PICTURES_ROOM`] with every
/// chat's; its name, or none (and it goes too) when the other chats' alone leave no room for it.
fn keep_picture(streams: &Path, dir: &Path, kind: &str, bytes: &[u8]) -> Result<Option<String>, String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    match std::fs::create_dir(dir) {
        Ok(()) => std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750)).map_err(|e| e.to_string())?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("the chat's directory: {e}")),
    }
    // Named by the order it came in, so the oldest sort first (the directory goes with the admin's chats when it stops).
    let millis = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let sequence = PICTURE_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!("{sequence:010}-{millis:013}.{kind}");
    let path = dir.join(&name);
    let mut file =
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o640).open(&path).map_err(|e| e.to_string())?;
    if let Err(why) = file.write_all(bytes) {
        let _ = std::fs::remove_file(&path);
        return Err(why.to_string());
    }
    let elsewhere: u64 = std::fs::read_dir(streams)
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(PICTURES))
        .filter(|other| other != dir)
        .map(|other| pictures_in(&other).iter().map(|(_, size)| size).sum::<u64>())
        .sum();
    // One the other chats' leave no room for goes alone, before any of this chat's goes for it.
    if elsewhere + bytes.len() as u64 > PICTURES_ROOM {
        let _ = std::fs::remove_file(&path);
        return Ok(None);
    }
    let mut kept = pictures_in(dir);
    let mut used: u64 = kept.iter().map(|(_, size)| size).sum();
    while kept.len() > 1 && (kept.len() > KEPT_PICTURES || elsewhere + used > PICTURES_ROOM) {
        let (old, size) = kept.remove(0);
        let _ = std::fs::remove_file(dir.join(old));
        used -= size;
    }
    Ok(Some(name))
}

/// Whether the chat's program is running, if the controller could say.
async fn runner_running(app: &Shared, session: &str) -> Option<bool> {
    let inspected = app.controller.inspect_session(session).await.ok()?;
    let runner = &inspected["containers"]["runner"];
    // No runner recorded is none running; one that could not be inspected says nothing.
    if runner.is_null() { Some(false) } else { runner["running"].as_bool() }
}

/// Ends the chat once its program has ended, with no terminal open to notice.
async fn reap_when_ended(app: Shared, session: Arc<Session>, generation: u64) {
    let mut every = tokio::time::interval(REAP_EVERY);
    every.tick().await;
    loop {
        every.tick().await;
        // A removal that fails is tried again at the next look.
        if runner_running(&app, &session.id).await == Some(false)
            && stop_chat(&app, &session, Some(generation)).await.is_ok()
        {
            return;
        }
    }
}

/// Whether a terminal's stream ended because its program did: the container follows it within a few seconds.
async fn program_ended(app: &Shared, session: &str) -> bool {
    for _ in 0..PROGRAM_END_LOOKS {
        if runner_running(app, session).await == Some(false) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    false
}

/// Ends the session's chat, or, given `only`, that chat alone: one that noticed its program end never ends the next.
async fn stop_chat(app: &Shared, session: &Arc<Session>, only: Option<u64>) -> Result<(), String> {
    let _changing = app.chat_changes.lock().await;
    let current = session.chat.lock().unwrap().as_ref().map(|chat| chat.generation);
    if only.is_some() && current != only {
        return Ok(());
    }
    end_chat(app, session).await
}

async fn end_chat(app: &Shared, session: &Arc<Session>) -> Result<(), String> {
    app.controller.chat_stop(&session.id).await?;
    forget(app, session);
    Ok(())
}

/// What the admin holds of a chat whose containers are gone: its record, which stops serving its socket, and the socket.
pub fn forget(app: &App, session: &Session) {
    if let Ok(id) = session.id.as_bytes().try_into() {
        app.chats_running.lock().unwrap().remove::<[u8; 12]>(&id);
    }
    *session.chat.lock().unwrap() = None;
    let _ = std::fs::remove_dir_all(directory(app, &session.id));
    session.agent.timeline.touch();
}

/// Which chat a terminal is for, when the page says (`opened`, see `Chat::shown`): another is refused, so what the page
/// pastes through that terminal, a picture's too, goes to the chat it shows.
#[derive(Deserialize)]
pub struct TerminalFor {
    #[serde(default)]
    chat: Option<String>,
}

/// A terminal on the session's chat: the latest one stays, an earlier one is told it was replaced.
pub async fn terminal(
    State(app): State<Shared>,
    headers: HeaderMap,
    UrlPath(id): UrlPath<String>,
    axum::extract::Query(TerminalFor { chat: asked }): axum::extract::Query<TerminalFor>,
    stream: Option<axum::Extension<crate::server::Stream>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let login = match app.auth.lock().unwrap().check_upgrade(&headers, &app.config.origin) {
        Ok(key) => key,
        Err(r) => return r.into_response(),
    };
    if app.config.demo.is_some() {
        return crate::api::not_in_the_demo();
    }
    let Some(session) = app.session_for(app.principal(login), &id) else { return no_session() };
    let opened =
        session.chat.lock().unwrap().as_mut().filter(|chat| asked.as_ref().is_none_or(|a| *a == chat.opened())).map(
            |chat| {
                chat.terminal += 1;
                (chat.generation, chat.terminal)
            },
        );
    let Some(opened) = opened else {
        return error(StatusCode::NOT_FOUND, Code::NoChat, "this session has no chat");
    };
    upgrade.max_message_size(MAX_INPUT).on_upgrade(move |socket| async move {
        let _stream = stream;
        run(app, session, login, opened, socket).await;
    })
}

/// How a terminal's relay ended.
enum Ended {
    /// The viewer left; the program goes on.
    Viewer,
    /// The exec's stream ended: the program ended, or a later terminal replaced this one.
    Stream,
    /// The session ended, or the login did.
    Closed,
}

/// What a viewer's text message says: the terminal's size.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Size {
    cols: u16,
    rows: u16,
}

async fn run(app: Shared, session: Arc<Session>, login: LoginKey, opened: (u64, u64), mut socket: WebSocket) {
    let (generation, opened) = opened;
    // Its chat may have ended while the upgrade was under way: this terminal never attaches to the next one.
    if session.chat.lock().unwrap().as_ref().is_none_or(|chat| chat.generation != generation) {
        close(&mut socket, CLOSE_REPLACED, "").await;
        return;
    }
    let stream = match app.controller.chat_attach(&session.id).await {
        Ok(stream) => stream,
        Err(why) => {
            tracing::warn!(session = %session.id, %why, "a chat's terminal did not attach");
            if program_ended(&app, &session.id).await {
                let _ = stop_chat(&app, &session, Some(generation)).await;
                close(&mut socket, CLOSE_ENDED, "").await;
            } else {
                close(&mut socket, 1011, "the terminal did not attach").await;
            }
            return;
        }
    };
    // Its chat may have been replaced while it attached, and the attachment be the next one's (whose generation is set
    // before its program starts): then it lets go, before anything typed or pasted through it is sent.
    if session.chat.lock().unwrap().as_ref().is_none_or(|chat| chat.generation != generation) {
        drop(stream);
        close(&mut socket, CLOSE_REPLACED, "").await;
        return;
    }
    let (mut output, mut input) = tokio::io::split(stream);
    let mut ended = session.ended.subscribe();
    let mut login_check = tokio::time::interval(LOGIN_EVERY);
    let mut buffer = vec![0u8; 64 * 1024];
    let how = loop {
        tokio::select! {
            read = output.read(&mut buffer) => match read {
                Ok(n) if n > 0 => {
                    let sent = tokio::time::timeout(WRITE_WITHIN, socket.send(Message::Binary(buffer[..n].to_vec().into())));
                    if !matches!(sent.await, Ok(Ok(()))) {
                        break Ended::Viewer;
                    }
                }
                _ => break Ended::Stream,
            },
            message = socket.recv() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if !matches!(tokio::time::timeout(WRITE_WITHIN, input.write_all(&bytes)).await, Ok(Ok(()))) {
                        break Ended::Stream;
                    }
                }
                Some(Ok(Message::Text(text))) => {
                    if let Ok(size) = serde_json::from_str::<Size>(&text) {
                        // A size the terminal cannot take changes nothing; the next one may.
                        let _ = app.controller.chat_resize(&session.id, size.cols, size.rows).await;
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break Ended::Viewer,
            },
            () = async { let _ = ended.wait_for(|ended| *ended).await; } => break Ended::Closed,
            _ = login_check.tick() => {
                if !app.auth.lock().unwrap().is_live(&login) {
                    break Ended::Closed;
                }
            }
        }
    };
    match how {
        Ended::Viewer => {}
        Ended::Closed => close(&mut socket, 1000, "").await,
        Ended::Stream => {
            let replaced = session
                .chat
                .lock()
                .unwrap()
                .as_ref()
                .is_none_or(|chat| chat.generation != generation || chat.terminal != opened);
            if replaced {
                close(&mut socket, CLOSE_REPLACED, "").await;
            } else if program_ended(&app, &session.id).await {
                let _ = stop_chat(&app, &session, Some(generation)).await;
                close(&mut socket, CLOSE_ENDED, "").await;
            } else {
                close(&mut socket, 1011, "the terminal ended").await;
            }
        }
    }
}

/// Says why the terminal ends, to a client that takes it within [`WRITE_WITHIN`]: one that stopped reading would
/// otherwise hold the socket, and its session, for as long as its connection lingers (over HTTP/2, where a socket
/// is a stream of a connection that goes on, that is for as long as the page stays open).
async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let said = socket.send(Message::Close(Some(CloseFrame { code, reason: reason.into() })));
    let _ = tokio::time::timeout(WRITE_WITHIN, said).await;
}

/// Gives `session` a chat on `account`, for a test: its generation.
#[cfg(test)]
pub fn test_chat(session: &Session, account: Account, collaborate: bool) -> u64 {
    let generation = rand::random();
    let made = Chat {
        account,
        generation,
        terminal: 0,
        serving: None,
        collaborate,
        turned_on: u64::from(collaborate),
        delivering: Arc::default(),
    };
    *session.chat.lock().unwrap() = Some(made);
    generation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_picture_is_known_by_its_bytes_and_nothing_else_is_taken() {
        assert_eq!(picture_kind(b"\x89PNG\r\n\x1a\n...."), Some("png"));
        assert_eq!(picture_kind(&[0xff, 0xd8, 0xff, 0xe0]), Some("jpg"));
        assert_eq!(picture_kind(b"GIF89a.."), Some("gif"));
        assert_eq!(picture_kind(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(picture_kind(b"RIFF\0\0\0\0WAVE"), None);
        assert_eq!(picture_kind(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
        assert_eq!(picture_kind(b""), None);
    }

    #[test]
    fn pasted_pictures_are_readable_by_the_group_alone_and_the_oldest_go() {
        use std::os::unix::fs::PermissionsExt;
        let streams = crate::private::test_dir("chat-pictures");
        let dir = streams.join("chat-one").join(PICTURES);
        std::fs::create_dir(streams.join("chat-one")).unwrap();
        let first = keep_picture(&streams, &dir, "png", b"one").unwrap().unwrap();
        assert!(first.ends_with(".png"));
        assert_eq!(std::fs::read(dir.join(&first)).unwrap(), b"one");
        assert_eq!(std::fs::metadata(dir.join(&first)).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o750);
        let mut last = first.clone();
        for _ in 1..KEPT_PICTURES + 3 {
            last = keep_picture(&streams, &dir, "png", b"more").unwrap().unwrap();
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), KEPT_PICTURES);
        assert!(!dir.join(&first).exists(), "the oldest went");
        assert!(dir.join(&last).exists(), "the newest stays");
        // A chat that ended took its directory: nothing makes it again.
        let ended = streams.join("chat-ended").join(PICTURES);
        assert!(keep_picture(&streams, &ended, "png", b"late").is_err());
        assert!(!streams.join("chat-ended").exists());
    }

    #[test]
    fn pasted_pictures_keep_to_their_room_the_chat_s_own_oldest_going_first() {
        let streams = crate::private::test_dir("chat-pictures-room");
        let (one, other) = (streams.join("chat-one").join(PICTURES), streams.join("chat-other").join(PICTURES));
        std::fs::create_dir(streams.join("chat-one")).unwrap();
        std::fs::create_dir(streams.join("chat-other")).unwrap();
        let third = vec![0u8; (PICTURES_ROOM / 3) as usize];
        let others = keep_picture(&streams, &other, "png", &third).unwrap().unwrap();
        let older = keep_picture(&streams, &one, "png", &third).unwrap().unwrap();
        let newer = keep_picture(&streams, &one, "png", &third).unwrap().unwrap();
        assert!(one.join(&older).exists() && one.join(&newer).exists(), "three thirds fit");
        let newest = keep_picture(&streams, &one, "png", &third).unwrap().unwrap();
        assert!(!one.join(&older).exists(), "this chat's oldest made room");
        assert!(one.join(&newer).exists() && one.join(&newest).exists() && other.join(&others).exists());
        // Another chat's pictures alone leave no room: the picture goes, and the chat's own stay.
        let most = vec![0u8; PICTURES_ROOM as usize - 1];
        assert_eq!(keep_picture(&streams, &other, "png", &most).unwrap(), None);
        assert!(other.join(&others).exists(), "{others}");
        assert_eq!(pictures_in(&other).len(), 1);
    }

    #[test]
    fn accounts_are_kept_with_a_name_and_a_program_and_survive_a_restart() {
        let dir = crate::private::test_dir("chat");
        let mut accounts = Accounts::load(&dir).unwrap();
        let first = accounts.create(" xpto ", Product::Codex).unwrap();
        assert_eq!(first.name, "xpto");
        assert!(first.id.len() == 16 && first.id.bytes().all(|b| b.is_ascii_hexdigit()));
        let second = accounts.create("xpto", Product::Claude).unwrap();
        assert_ne!(first.id, second.id, "the same name twice is two accounts");
        let third = accounts.create("xpto", Product::Agy).unwrap();
        let fourth = accounts.create("xpto", Product::Muse).unwrap();
        assert_eq!(accounts.create(" ", Product::Codex), Err(Refused::BadName));
        assert_eq!(accounts.create(&"x".repeat(crate::tokens::MAX_NAME + 1), Product::Codex), Err(Refused::BadName));

        accounts.remove(&first.id).unwrap();
        let restarted = Accounts::load(&dir).unwrap();
        assert_eq!(restarted.list().len(), 3);
        assert_eq!(restarted.get(&second.id).unwrap().product, Product::Claude);
        assert_eq!(restarted.get(&third.id).unwrap().product, Product::Agy);
        assert_eq!(restarted.get(&fourth.id).unwrap().product, Product::Muse);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(FILE)).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn no_more_accounts_than_the_most() {
        let dir = crate::private::test_dir("chat");
        let mut accounts = Accounts::load(&dir).unwrap();
        for n in 0..MAX_ACCOUNTS {
            accounts.create(&n.to_string(), Product::Codex).unwrap();
        }
        assert_eq!(accounts.create("one more", Product::Codex), Err(Refused::TooMany));
    }
}
