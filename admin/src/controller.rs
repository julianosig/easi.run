//! The controller's closed operation set, over its Unix socket: one JSON request line, one JSON response line.

use std::path::PathBuf;
use std::time::Duration;

use line::Line;
use serde_json::{Value, json};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

use crate::app::Locale;

const DEADLINE: Duration = Duration::from_secs(120);
/// How long reaching the controller and writing a request may take.
const SEND_DEADLINE: Duration = Duration::from_secs(10);
/// The longest answer, its line feed included.
const MAX_RESPONSE: usize = 256 * 1024;
/// The read buffer of a connection to the controller: an 11 MiB answer on the agent's link took 10-25% less time to
/// read through 64 KiB than through `BufReader`'s default 8 KiB, and 256 KiB gained little more.
const LINK_BUFFER: usize = 64 * 1024;

/// Whether `error` is the controller's refusal of a session it does not hold in this run (after the controller
/// restarted while the admin stayed up): `stop_session` still reclaims its resources by label.
pub fn is_unknown_session(error: &str) -> bool {
    error == "controller: unknown session"
}

/// What a new session is to be.
pub struct NewSession<'a> {
    pub session: &'a str,
    pub url: &'a str,
    pub devtools: bool,
    pub size: (u32, u32),
    /// What its screen refreshes at while nobody watches, and at the most.
    pub idle_fps: u8,
    pub max_fps: u8,
    pub locale: &'a Locale,
    pub lane: Option<u8>,
    pub egress: Option<&'a egress::Upstream>,
    pub kiosk: bool,
    /// The controller must enforce the walled garden (the public demo).
    pub walled: bool,
    /// The session starts from a saved profile (see `profiles`).
    pub profile: bool,
    /// Its Chrome's DevTools on the host's loopback, through the controller's relay (DevTools mode only).
    pub cdp: bool,
}

#[derive(Clone)]
pub struct Controller {
    socket: PathBuf,
}

impl Controller {
    pub fn new(socket: PathBuf) -> Controller {
        Controller { socket }
    }

    async fn request(&self, body: Value) -> Result<(Value, BufReader<UnixStream>), String> {
        let mut line = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
        line.push(b'\n');
        // Reaching the controller and handing it the request are bounded too, not only its answer.
        let sent = tokio::time::timeout(SEND_DEADLINE, async {
            let mut stream = UnixStream::connect(&self.socket).await?;
            stream.write_all(&line).await?;
            Ok::<_, std::io::Error>(stream)
        })
        .await
        .map_err(|_| "controller: not reached in time".to_owned())?
        .map_err(|e| format!("controller: {e}"))?;
        // The agent's link reads its answers, up to 16 MiB a line, through this buffer (see `agent_attach`); it is made
        // here because it may already hold bytes past the response line.
        let mut stream = BufReader::with_capacity(LINK_BUFFER, sent);
        let read = tokio::time::timeout(DEADLINE, line::read(&mut stream, MAX_RESPONSE - 1))
            .await
            .map_err(|_| "controller: no answer in time".to_owned())?
            .map_err(|e| format!("controller: {e}"))?;
        let response = match read {
            Line::Complete(response) => response,
            Line::TooLong => return Err("controller: the answer is too long".into()),
            Line::Closed => return Err("controller: closed without answering".into()),
        };
        let value: Value = serde_json::from_slice(&response).map_err(|e| format!("controller: {e}"))?;
        if value.get("ok") != Some(&Value::Bool(true)) {
            let why = value.get("error").and_then(Value::as_str).unwrap_or("refused").to_owned();
            return Err(format!("controller: {why}"));
        }
        Ok((value, stream))
    }

    /// Asks `op` of the session `session`.
    async fn session_request(&self, op: &str, session: &str) -> Result<(Value, BufReader<UnixStream>), String> {
        self.request(json!({"op": op, "session": session})).await
    }

    /// Creates the session; its CDP port, when it asked for CDP.
    pub async fn create_session(&self, new: &NewSession<'_>) -> Result<Option<u16>, String> {
        let (width, height) = new.size;
        let mut op = json!({
            "op": "create_session", "session": new.session, "url": new.url, "devtools": new.devtools,
            "width": width, "height": height, "timezone": new.locale.timezone, "languages": new.locale.languages,
            "idle_fps": new.idle_fps, "max_fps": new.max_fps,
        });
        if let Some(lane) = new.lane {
            op["lane"] = json!(lane);
        }
        if let Some(egress) = new.egress {
            op["egress"] = json!(egress);
        }
        if new.kiosk {
            op["kiosk"] = json!(true);
        }
        if new.walled {
            op["walled"] = json!(true);
        }
        if new.profile {
            op["profile"] = json!(true);
        }
        if new.cdp {
            op["cdp"] = json!(true);
        }
        let (answer, _) = self.request(op).await?;
        match (new.cdp, answer.get("cdp_port").and_then(Value::as_u64).and_then(|p| u16::try_from(p).ok())) {
            (true, Some(port)) => Ok(Some(port)),
            (true, None) => Err("controller: no CDP port in its answer".into()),
            (false, _) => Ok(None),
        }
    }

    /// Starts the session's chat: its program, in the home of `account`, working in that home's `place`.
    pub async fn chat_start(
        &self,
        session: &str,
        account: &str,
        product: crate::chat::Product,
        place: &str,
        others: &[String],
    ) -> Result<(), String> {
        let op = json!({
            "op": "chat_start", "session": session, "account": account, "product": product, "place": place,
            "others": others,
        });
        self.request(op).await.map(|_| ())
    }

    pub async fn chat_stop(&self, session: &str) -> Result<(), String> {
        self.session_request("chat_stop", session).await.map(|_| ())
    }

    /// The session's chat's terminal: its bytes, both ways, for as long as the stream stays open.
    pub async fn chat_attach(&self, session: &str) -> Result<BufReader<UnixStream>, String> {
        self.session_request("chat_attach", session).await.map(|(_, stream)| stream)
    }

    pub async fn chat_resize(&self, session: &str, cols: u16, rows: u16) -> Result<(), String> {
        let op = json!({"op": "chat_resize", "session": session, "cols": cols, "rows": rows});
        self.request(op).await.map(|_| ())
    }

    /// What the session's folder takes on disk, in bytes, as its chat's runner counts it: none when it does not say.
    /// What the chat's session folder (with its conversations) and its account's home take, each if counted.
    pub async fn chat_usage(&self, session: &str) -> Result<(Option<u64>, Option<u64>), String> {
        let (answer, _) = self.session_request("chat_usage", session).await?;
        Ok((answer["bytes"].as_u64(), answer["account_bytes"].as_u64()))
    }

    /// The standard streams of one of the execs of a message between chats (`chat_say`, `chat_send`, `chat_receive`, see
    /// `collab`) in `session`'s chat: what it is given, then what it answers once that is closed.
    pub async fn chat_exec(&self, op: &str, session: &str) -> Result<BufReader<UnixStream>, String> {
        self.session_request(op, session).await.map(|(_, stream)| stream)
    }

    /// Removes an account's home.
    pub async fn account_remove(&self, account: &str) -> Result<(), String> {
        self.request(json!({"op": "account_remove", "account": account})).await.map(|_| ())
    }

    /// Stops a session; one the controller does not hold is reclaimed by its label, so a retried stop succeeds.
    pub async fn stop_session(&self, session: &str) -> Result<(), String> {
        self.session_request("stop_session", session).await.map(|_| ())
    }

    pub async fn inspect_session(&self, session: &str) -> Result<Value, String> {
        self.session_request("inspect_session", session).await.map(|(v, _)| v)
    }

    /// Starts the session's one agent exec and returns the stream that now carries its standard streams.
    pub async fn agent_attach(&self, session: &str) -> Result<BufReader<UnixStream>, String> {
        self.session_request("agent_attach", session).await.map(|(_, stream)| stream)
    }

    /// Kills the agent container; succeeds only with the controller's proof that it no longer runs.
    pub async fn agent_terminate(&self, session: &str) -> Result<(), String> {
        let (value, _) = self.session_request("agent_terminate", session).await?;
        if value.get("exited") == Some(&Value::Bool(true)) {
            Ok(())
        } else {
            Err("controller: the agent was not proven stopped".into())
        }
    }

    pub async fn agent_restart(&self, session: &str) -> Result<(), String> {
        self.session_request("agent_restart", session).await.map(|_| ())
    }

    /// Starts the session's `profile-restore` (see `profiles`) and returns the stream that now carries its standard
    /// streams: the archive to it, its answer back.
    pub async fn profile_restore(&self, session: &str) -> Result<BufReader<UnixStream>, String> {
        self.session_request("profile_restore", session).await.map(|(_, stream)| stream)
    }

    /// Starts the session's `profile-save` and returns the stream that now carries the profile back.
    pub async fn profile_save(&self, session: &str) -> Result<BufReader<UnixStream>, String> {
        self.session_request("profile_save", session).await.map(|(_, stream)| stream)
    }

    /// Checks an upstream from where a session's proxy reaches it (see `egresses::check`): the check's outcome.
    pub async fn check_egress(&self, upstream: &egress::Upstream) -> Result<Value, String> {
        let (value, _) = self.request(json!({"op": "check_egress", "upstream": upstream})).await?;
        value.get("outcome").cloned().ok_or_else(|| "controller: the check gave no outcome".to_owned())
    }

    pub async fn cleanup(&self) -> Result<Value, String> {
        self.request(json!({"op": "cleanup"})).await.map(|(v, _)| v)
    }
}

/// A controller for a test, on a Unix socket at `path`: each connection, taken in turn, is handed to `serve` with the
/// request its first line holds, and served before the next is taken.
#[cfg(test)]
pub fn fake<F, S>(path: PathBuf, mut serve: F) -> Controller
where
    F: FnMut(Value, BufReader<UnixStream>) -> S + Send + 'static,
    S: Future<Output = ()> + Send,
{
    use tokio::io::AsyncBufReadExt;
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            serve(serde_json::from_str(&line).unwrap(), stream).await;
        }
    });
    Controller::new(path)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt};

    use super::*;

    #[tokio::test]
    async fn the_agent_s_link_reads_through_a_large_buffer_that_keeps_what_came_past_the_response() {
        let dir = crate::private::test_dir("controller-link");
        let path = dir.join("controller.sock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let next = format!("{}\n", "a".repeat(32 * 1024));
        let sent = format!("{{\"ok\":true}}\n{next}");
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = vec![0u8; 256];
            let _ = stream.read(&mut request).await;
            stream.write_all(sent.as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        let mut link = Controller::new(path).agent_attach("abc").await.unwrap();
        // One read took more than the default 8 KiB.
        assert!(link.buffer().len() > 8 * 1024, "{} bytes buffered", link.buffer().len());
        let mut read = String::new();
        link.read_line(&mut read).await.unwrap();
        assert_eq!(read, next);
    }
}
