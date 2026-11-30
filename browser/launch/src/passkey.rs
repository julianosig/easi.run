//! A passkey in the page that shows, for one sign-in or one registration of the agent's ([`Passkey`]), over the
//! launcher's private DevTools pipe: Chromium's virtual authenticator (the `WebAuthn` domain, the one WebDriver's
//! virtual authenticators use), put on that page's session alone and taken off again. The admin chose the passkey and
//! its counter (see the admin's `passkeys`); this only puts it in, hears what the page did with it, and takes it out.
//!
//! What the display hears, on the answer pipe, is two JSON lines, then the pipe's end: the first once the passkey is
//! in (`{"armed": true, "url"}`) or why it is not (`{"armed": false, "error"}`); the last once it is out again (or
//! never went in): `{"outcome", "count", "cleanup", "credential"}`. `cleanup` is `done` only once Chromium answered
//! the command that takes the page's authenticators away (`WebAuthn.disable`), or nothing was ever put in, or what
//! held it is gone (its page, its browser); else `unconfirmed`. `count` is the highest counter a sign-in signed with
//! (none for none); `credential`, for a registration, the passkey the page made, private key included.
//!
//! No line of the launcher's log says anything of a passkey's key: what Chromium sends back with one (each
//! `WebAuthn` event carries the credential's private key) is read here and never printed.

use std::collections::HashMap;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::sync::mpsc::{Sender, channel};

use serde_json::{Value, json};

/// What a passkey request asks: sign in with the credential given, or let the page register one.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    SignIn,
    Register,
}

/// A step of putting the passkey in, or of taking it out, as its command's answer says.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Step {
    Enable,
    Authenticator,
    Credential,
    /// Taking it out: its credentials cleared, its authenticator removed, the page's authenticators taken away.
    Clear,
    Remove,
    Disable,
}

/// One passkey operation, from the request to the last line on its answer.
pub struct Passkey {
    mode: Mode,
    rp_id: String,
    /// The credential to put in, as `WebAuthn.addCredential` takes it (sign-in only): given away once sent.
    credential: Option<Value>,
    /// The most a sign-in's counter may reach (the admin's reserve): past it, the passkey is taken out.
    ceiling: Option<u64>,
    /// The page's session, once the page that shows is found, and the address it showed then.
    pub session: Option<String>,
    url: String,
    authenticator: Option<String>,
    /// The commands awaited, each with its step.
    pending: HashMap<u64, Step>,
    /// Whether a `WebAuthn` command went to the page: from then on, ending takes the authenticator away.
    touched: bool,
    /// The credential a sign-in put in: only its signatures count.
    credential_id: Option<String>,
    /// How many of the commands that take it out the queue took (each once, in order), and whether one failed.
    cleaned: usize,
    cleanup_failed: bool,
    armed: bool,
    /// Once ending: how it ended.
    outcome: Option<&'static str>,
    count: Option<u64>,
    /// Whether the credential signed at all (a counterless one says no counter).
    asserted: bool,
    captured: Option<Value>,
    /// The answer's lines go here, in order, to a thread that writes them: the pipe may wait for its reader.
    lines: Option<Sender<String>>,
}

/// How a passkey ended that never went in, and why.
pub fn refusal(why: &str) -> (String, String) {
    let ended = json!({"outcome": why, "count": null, "asserted": false, "cleanup": "done"});
    (json!({"armed": false, "error": why}).to_string(), ended.to_string())
}

/// Writes `lines` on `pipe` on a thread of its own, in order, then closes it.
fn writer(pipe: OwnedFd) -> Option<Sender<String>> {
    let (send, lines) = channel::<String>();
    let mut pipe = std::fs::File::from(pipe);
    let spawned = std::thread::Builder::new().name("passkey".into()).spawn(move || {
        for line in lines {
            if pipe.write_all(format!("{line}\n").as_bytes()).is_err() {
                eprintln!("browser-launch: passkey: a word to the display did not go");
                return;
            }
        }
    });
    spawned.ok().map(|_| send)
}

/// Answers a request that is refused at once (`why`), nothing put in.
pub fn refuse(pipe: OwnedFd, why: &str) {
    if let Some(lines) = writer(pipe) {
        let (armed, ended) = refusal(why);
        let _ = lines.send(armed);
        let _ = lines.send(ended);
    }
}

/// The host of an https address, lowercased; none for any other address.
pub fn https_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?;
    // An IPv6 literal is no relying party's domain.
    if host.starts_with('[') {
        return None;
    }
    let host = host.split(':').next()?.to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Whether a page at `url` may use a passkey of `rp_id`: an https page whose host is the relying party's domain or a
/// subdomain of it, as WebAuthn scopes a credential (Chromium checks each ceremony's own relying party too).
pub fn in_scope(url: &str, rp_id: &str) -> bool {
    https_host(url).is_some_and(|host| host == rp_id || host.ends_with(&format!(".{rp_id}")))
}

/// A relying party's domain as a request may name it: lowercase letters, digits, hyphens and dots, at most 253.
fn valid_rp_id(rp_id: &str) -> bool {
    !rp_id.is_empty()
        && rp_id.len() <= 253
        && !rp_id.starts_with('.')
        && !rp_id.ends_with('.')
        && rp_id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
}

impl Passkey {
    /// The operation `request` asks (JSON: `mode` `sign_in` or `register`, `rp_id`, and for a sign-in `credential`, as
    /// `WebAuthn.addCredential` takes it, of that relying party, and `ceiling`), answered on `pipe`; or the refusal to
    /// answer with when it asks nothing that can be done (none when even that cannot be said).
    pub fn asked(request: &str, pipe: OwnedFd) -> Result<Passkey, Option<(OwnedFd, &'static str)>> {
        let Ok(request) = serde_json::from_str::<Value>(request) else { return Err(Some((pipe, "request"))) };
        let rp_id = request["rp_id"].as_str().unwrap_or_default().to_owned();
        if !valid_rp_id(&rp_id) {
            return Err(Some((pipe, "request")));
        }
        let (mode, credential) = match request["mode"].as_str() {
            Some("register") => (Mode::Register, None),
            Some("sign_in") => {
                let credential = request["credential"].clone();
                // The credential is the relying party's the request names, and one a page finds by itself.
                if credential["rpId"].as_str() != Some(&rp_id) || credential["privateKey"].as_str().is_none() {
                    return Err(Some((pipe, "request")));
                }
                (Mode::SignIn, Some(credential))
            }
            _ => return Err(Some((pipe, "request"))),
        };
        // With no thread to write its words, the pipe closes with none: whoever reads it takes nothing as put in.
        let Some(lines) = writer(pipe) else { return Err(None) };
        let credential_id = credential.as_ref().and_then(|c| c["credentialId"].as_str()).map(str::to_owned);
        Ok(Passkey {
            mode,
            rp_id,
            credential,
            ceiling: request["ceiling"].as_u64(),
            session: None,
            url: String::new(),
            authenticator: None,
            pending: HashMap::new(),
            touched: false,
            credential_id,
            cleaned: 0,
            cleanup_failed: false,
            armed: false,
            outcome: None,
            count: None,
            asserted: false,
            captured: None,
            lines: Some(lines),
        })
    }

    /// Ends it before anything was put in, saying `why`.
    pub fn refused(mut self, why: &'static str) {
        self.outcome = Some(why);
        self.close("done");
    }

    /// Whether it is ending (taking the passkey out, or done).
    pub fn ending(&self) -> bool {
        self.outcome.is_some()
    }

    /// Whether its answer has had its last line: nothing more is done with it.
    pub fn done(&self) -> bool {
        self.lines.is_none()
    }

    fn say(&mut self, line: String) {
        if let Some(lines) = &self.lines {
            let _ = lines.send(line);
        }
    }

    /// The last line, then the pipe's end.
    fn close(&mut self, cleanup: &str) {
        if !self.armed {
            let why = self.outcome.unwrap_or("gone");
            self.say(json!({"armed": false, "error": why}).to_string());
            self.armed = true;
        }
        let mut ended = json!({
            "outcome": self.outcome.unwrap_or("gone"), "count": self.count, "asserted": self.asserted, "cleanup": cleanup,
        });
        if let Some(credential) = self.captured.take() {
            ended["credential"] = credential;
        }
        self.say(ended.to_string());
        self.lines = None;
    }

    /// The page that shows was found, on `session`, at `url`: out of the relying party's scope, it is refused; else
    /// the page's authenticator is set up, through `send` (a command for that session, its id once queued).
    pub fn found(&mut self, session: &str, url: &str, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        if !in_scope(url, &self.rp_id) {
            self.outcome = Some("scope");
            self.close("done");
            return;
        }
        (self.session, self.url) = (Some(session.to_owned()), url.to_owned());
        self.touched = true;
        let options = json!({"options": {
            "protocol": "ctap2", "ctap2Version": "ctap2_1", "transport": "internal", "hasResidentKey": true,
            "hasUserVerification": true, "isUserVerified": true, "automaticPresenceSimulation": true,
            "defaultBackupEligibility": true, "defaultBackupState": false,
        }});
        let enabled = send("WebAuthn.enable", r#"{"enableUI":false}"#).map(|id| self.pending.insert(id, Step::Enable));
        let added = send("WebAuthn.addVirtualAuthenticator", &options.to_string());
        match (enabled, added) {
            (Some(_), Some(id)) => {
                self.pending.insert(id, Step::Authenticator);
            }
            _ => self.end("browser", send),
        }
    }

    /// Chromium's answer `message` to command `step` of this operation.
    pub fn answered(&mut self, step: Step, message: &Value, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        if matches!(step, Step::Clear | Step::Remove | Step::Disable) {
            // Each must have gone through: one that failed leaves nothing saying the passkey is out.
            self.cleanup_failed |= message.get("error").is_some();
            if step == Step::Disable {
                self.close(if self.cleanup_failed { "unconfirmed" } else { "done" });
            }
            return;
        }
        if self.ending() {
            // Its authenticator, made while it was being taken out: known still, so a registration the page made
            // with it is kept (the disable already queued takes it away).
            if step == Step::Authenticator {
                if let Some(authenticator) = message["result"]["authenticatorId"].as_str() {
                    self.authenticator = Some(authenticator.to_owned());
                }
                // The cleanup waited for this answer.
                self.cleanup(send);
            }
            return;
        }
        if message.get("error").is_some() {
            self.end("browser", send);
            return;
        }
        match step {
            Step::Enable => {}
            Step::Authenticator => {
                let Some(authenticator) = message["result"]["authenticatorId"].as_str() else {
                    return self.end("browser", send);
                };
                self.authenticator = Some(authenticator.to_owned());
                match self.credential.take() {
                    Some(credential) => {
                        let params = json!({"authenticatorId": authenticator, "credential": credential});
                        match send("WebAuthn.addCredential", &params.to_string()) {
                            Some(id) => {
                                self.pending.insert(id, Step::Credential);
                            }
                            None => self.end("browser", send),
                        }
                    }
                    None => self.arm(),
                }
            }
            Step::Credential => self.arm(),
            Step::Clear | Step::Remove | Step::Disable => {}
        }
    }

    fn arm(&mut self) {
        self.armed = true;
        // Bounded as an address the browser is told to open is: the display reads a line of at most so much.
        let mut url = self.url.clone();
        url.truncate(url.floor_char_boundary(display_protocol::frame::MAX_PAGE_URL));
        self.say(json!({"armed": true, "url": url}).to_string());
    }

    /// A credential of this operation's authenticator signed in (`WebAuthn.credentialAsserted`): its counter is kept.
    /// The operation goes on (Chromium may ask the authenticator silently first), unless the counter reached its
    /// ceiling.
    pub fn asserted(
        &mut self,
        authenticator: &str,
        credential: &Value,
        send: &mut dyn FnMut(&str, &str) -> Option<u64>,
    ) {
        // Until its last word: one that signs while it is being taken out is counted too.
        if self.authenticator.as_deref() != Some(authenticator) || self.done() {
            return;
        }
        // A credential the page made on the same authenticator meanwhile is not the one put in.
        if self.credential_id.as_ref().is_some_and(|id| credential["credentialId"].as_str() != Some(id.as_str())) {
            return;
        }
        self.asserted = true;
        // A counterless credential says -1: it signed with none.
        if let Some(count) = credential["signCount"].as_u64() {
            self.count = Some(self.count.map_or(count, |seen| seen.max(count)));
            if self.ceiling.is_some_and(|ceiling| count >= ceiling) {
                self.end("ceiling", send);
            }
        }
    }

    /// The page registered a credential with this operation's authenticator (`WebAuthn.credentialAdded`): for a
    /// registration, the first one, of its relying party and one a page finds by itself, is what the operation was
    /// for, and it ends. Any other is left in the authenticator, which ending takes away with it.
    pub fn added(&mut self, authenticator: &str, credential: &Value, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        // Until its last word: a registration the page made while it was being taken out is still kept.
        if self.authenticator.as_deref() != Some(authenticator)
            || self.done()
            || self.mode != Mode::Register
            || self.captured.is_some()
        {
            return;
        }
        let ours = credential["rpId"].as_str() == Some(&self.rp_id) && credential["isResidentCredential"] == true;
        if !ours || credential["privateKey"].as_str().is_none() {
            return;
        }
        // What the page named its user, bounded: the last word must fit a line the display reads.
        let field = |name: &str| match credential.get(name) {
            Some(Value::String(text)) if matches!(name, "userName" | "userDisplayName") => {
                Value::String(text.chars().take(256).collect())
            }
            Some(value) => value.clone(),
            None => Value::Null,
        };
        let mut captured = serde_json::Map::new();
        for name in [
            "credentialId",
            "rpId",
            "privateKey",
            "userHandle",
            "signCount",
            "isResidentCredential",
            "backupEligibility",
            "backupState",
            "userName",
            "userDisplayName",
        ] {
            captured.insert(name.to_owned(), field(name));
        }
        self.captured = Some(Value::Object(captured));
        self.end("registered", send);
    }

    /// The page's main frame went to `url`: away from the relying party's scope, the passkey is taken out.
    pub fn navigated(&mut self, url: &str, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        if !self.ending() && !in_scope(url, &self.rp_id) {
            self.end("left", send);
        }
    }

    /// Its page's session went (the tab closed, or the browser let it go): what Chromium kept for that session went
    /// with it, so there is nothing left to take out.
    pub fn gone(&mut self) {
        self.outcome.get_or_insert("gone");
        self.close("done");
    }

    /// Takes the passkey out (`outcome` says why): the page's authenticators are taken away, and the operation ends
    /// once Chromium answered that. One that never put anything in ends at once; one whose command could not be
    /// queued ends with its cleanup unconfirmed.
    pub fn end(&mut self, outcome: &'static str, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        if self.done() {
            return;
        }
        self.outcome.get_or_insert(outcome);
        self.credential = None;
        if !self.touched || self.session.is_none() {
            self.close("done");
            return;
        }
        // Its authenticator is being made: its id is waited for, so its credentials can be cleared too (a page may
        // already be registering with it), and the cleanup begins with that answer.
        if self.authenticator.is_none() && self.pending.values().any(|step| *step == Step::Authenticator) {
            return;
        }
        self.cleanup(send);
    }

    /// Asks Chromium to take the passkey out, as [`Passkey::end`] says.
    fn cleanup(&mut self, send: &mut dyn FnMut(&str, &str) -> Option<u64>) {
        // Its credentials cleared first (a ceremony already under way holds the authenticator's state, which this
        // empties), the authenticator removed, then the page's authenticators taken away: Chromium answers a
        // session's commands in order, and only the last one's answer ends it. A command the queue did not take is
        // asked again at the next stop, after those it took, which are not asked twice: until then, it stays, so a
        // stop can still reach it.
        let mut steps = Vec::new();
        if let Some(authenticator) = self.authenticator.clone() {
            let params = json!({"authenticatorId": authenticator}).to_string();
            steps.push(("WebAuthn.clearCredentials", params.clone(), Step::Clear));
            steps.push(("WebAuthn.removeVirtualAuthenticator", params, Step::Remove));
        }
        steps.push(("WebAuthn.disable", "{}".to_owned(), Step::Disable));
        for (method, params, step) in steps.into_iter().skip(self.cleaned) {
            let Some(id) = send(method, &params) else { return };
            self.pending.insert(id, step);
            self.cleaned += 1;
        }
    }

    /// The step command `id` answers, taken out of those awaited.
    pub fn awaited(&mut self, id: u64) -> Option<Step> {
        self.pending.remove(&id)
    }
}

impl Drop for Passkey {
    /// However it goes before its last line (its browser relaunched, the launcher ends, or the page that shows was
    /// never found): said, so nobody waits for it. What it put in a browser that is gone went with that browser; in
    /// a browser still running, nothing proves it was taken out.
    fn drop(&mut self) {
        if self.lines.is_some() {
            self.outcome.get_or_insert("gone");
            self.close(if self.touched { "unconfirmed" } else { "done" });
        }
    }
}

/// The answer to a passkey request, in tests: its lines, read once the pipe's last writer closed.
#[cfg(test)]
pub fn lines(read: OwnedFd) -> Vec<Value> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::from(read).read_to_string(&mut text).unwrap();
    text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe() -> (OwnedFd, OwnedFd) {
        rustix::pipe::pipe_with(rustix::pipe::PipeFlags::CLOEXEC).unwrap()
    }

    /// The commands a [`recorder`] queued: each one's id, method and params.
    type Sent = std::rc::Rc<std::cell::RefCell<Vec<(u64, String, String)>>>;

    /// A sender that queues every command, as the launcher's queue does, numbering them.
    fn recorder() -> (Sent, impl FnMut(&str, &str) -> Option<u64>) {
        let sent = Sent::default();
        let log = sent.clone();
        let send = move |method: &str, params: &str| {
            let id = log.borrow().len() as u64 + 1;
            log.borrow_mut().push((id, method.to_owned(), params.to_owned()));
            Some(id)
        };
        (sent, send)
    }

    const SIGN_IN: &str = r#"{"mode":"sign_in","rp_id":"example.com","ceiling":5000,"credential":{"credentialId":"Y3JlZA==","isResidentCredential":true,"rpId":"example.com","privateKey":"S0VZ","userHandle":"dQ==","signCount":4000}}"#;

    #[test]
    fn a_page_is_in_scope_only_over_https_on_the_relying_partys_domain_or_below() {
        assert!(in_scope("https://example.com/login", "example.com"));
        assert!(in_scope("https://accounts.example.com:8443/x?y#z", "example.com"));
        assert!(in_scope("https://user@Example.COM/", "example.com"));
        assert!(!in_scope("http://example.com/", "example.com"), "not https");
        assert!(!in_scope("https://badexample.com/", "example.com"), "a suffix, not a subdomain");
        assert!(!in_scope("https://example.com.evil.test/", "example.com"));
        assert!(!in_scope("https://[::1]/", "example.com"));
        assert!(!in_scope("about:blank", "example.com"));
    }

    #[test]
    fn a_request_names_a_valid_relying_party_and_a_sign_in_one_of_its_credentials() {
        for bad in [
            "{",
            r#"{"mode":"sign_in","rp_id":"example.com","credential":{"rpId":"other.com","privateKey":"S0VZ"}}"#,
            r#"{"mode":"sign_in","rp_id":"example.com","credential":{"rpId":"example.com"}}"#,
            r#"{"mode":"register","rp_id":"Example.com"}"#,
            r#"{"mode":"register","rp_id":".example.com"}"#,
            r#"{"mode":"delete","rp_id":"example.com"}"#,
        ] {
            let (_read, write) = pipe();
            assert!(Passkey::asked(bad, write).is_err(), "{bad}");
        }
        let (_read, write) = pipe();
        assert!(Passkey::asked(r#"{"mode":"register","rp_id":"example.com"}"#, write).is_ok());
    }

    #[test]
    fn a_sign_in_is_put_in_says_so_keeps_the_highest_counter_and_is_taken_out_once_chromium_says_so() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://accounts.example.com/login", &mut send);
        let methods: Vec<String> = sent.borrow().iter().map(|(_, m, _)| m.clone()).collect();
        assert_eq!(methods, ["WebAuthn.enable", "WebAuthn.addVirtualAuthenticator"]);
        assert!(sent.borrow()[0].2.contains(r#""enableUI":false"#));
        let step = passkey.awaited(1).unwrap();
        passkey.answered(step, &json!({"result": {}}), &mut send);
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        let (id, method, params) = sent.borrow()[2].clone();
        assert_eq!(method, "WebAuthn.addCredential");
        assert!(params.contains(r#""authenticatorId":"A""#) && params.contains(r#""privateKey":"S0VZ""#));
        assert!(passkey.credential.is_none(), "the key is given away once sent");
        let step = passkey.awaited(id).unwrap();
        passkey.answered(step, &json!({"result": {}}), &mut send);
        // Another authenticator's word is not this one's.
        passkey.asserted("B", &json!({"signCount": 9999}), &mut send);
        passkey.asserted("A", &json!({"credentialId": "Y3JlZA==", "signCount": 4001}), &mut send);
        // Another credential of the same authenticator is not the one put in.
        passkey.asserted("A", &json!({"credentialId": "b3RoZXI=", "signCount": 9000}), &mut send);
        passkey.asserted("A", &json!({"credentialId": "Y3JlZA==", "signCount": 4002}), &mut send);
        assert!(!passkey.ending(), "a sign-in goes on: Chromium may have asked silently first");
        passkey.end("stopped", &mut send);
        let methods: Vec<String> = sent.borrow()[3..].iter().map(|(_, m, _)| m.clone()).collect();
        assert_eq!(methods, ["WebAuthn.clearCredentials", "WebAuthn.removeVirtualAuthenticator", "WebAuthn.disable"]);
        let (disable, _, _) = sent.borrow()[5].clone();
        // A signature while it is being taken out still counts.
        passkey.asserted("A", &json!({"credentialId": "Y3JlZA==", "signCount": 4003}), &mut send);
        assert!(!passkey.done(), "not done before Chromium answers the disable");
        // The authenticator's removal failed: a disable that went through says nothing of it.
        let remove = sent.borrow()[4].0;
        let step = passkey.awaited(remove).unwrap();
        passkey.answered(step, &json!({"error": {"message": "no such authenticator"}}), &mut send);
        let step = passkey.awaited(disable).unwrap();
        passkey.answered(step, &json!({"result": {}}), &mut send);
        assert!(passkey.done());
        drop(passkey);
        let said = lines(read);
        assert_eq!(said[0], json!({"armed": true, "url": "https://accounts.example.com/login"}));
        assert_eq!(said[1], json!({"outcome": "stopped", "count": 4003, "asserted": true, "cleanup": "unconfirmed"}));
        assert_eq!(said.len(), 2);
    }

    #[test]
    fn a_registration_captures_the_first_credential_of_its_relying_party_and_ends_there() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(r#"{"mode":"register","rp_id":"example.com"}"#, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        let credential = |rp: &str, resident: bool| {
            json!({"credentialId": "Yw", "rpId": rp, "privateKey": "S0VZ", "userHandle": "dQ", "signCount": 1,
                   "isResidentCredential": resident, "backupEligibility": true, "backupState": false,
                   "userName": "alice", "largeBlob": "eA"})
        };
        passkey.added("A", &credential("other.com", true), &mut send);
        passkey.added("A", &credential("example.com", false), &mut send);
        assert!(!passkey.ending(), "neither is the registration asked for");
        passkey.added("A", &credential("example.com", true), &mut send);
        assert!(passkey.ending());
        let (disable, method, _) = sent.borrow().last().cloned().unwrap();
        assert_eq!(method, "WebAuthn.disable");
        let step = passkey.awaited(disable).unwrap();
        passkey.answered(step, &json!({"result": {}}), &mut send);
        drop(passkey);
        let said = lines(read);
        assert_eq!(said[0], json!({"armed": true, "url": "https://example.com/"}));
        assert_eq!(said[1]["outcome"], "registered");
        assert_eq!(said[1]["cleanup"], "done");
        assert_eq!(said[1]["credential"]["privateKey"], "S0VZ");
        assert_eq!(said[1]["credential"]["userDisplayName"], Value::Null);
        assert!(said[1]["credential"].get("largeBlob").is_none(), "only the fields a vault keeps");
    }

    #[test]
    fn a_page_out_of_scope_is_refused_with_nothing_put_in_and_one_that_leaves_takes_it_out() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://evil.test/", &mut send);
        assert!(sent.borrow().is_empty() && passkey.done());
        drop(passkey);
        assert_eq!(
            lines(read),
            [
                json!({"armed": false, "error": "scope"}),
                json!({"outcome": "scope", "count": null, "asserted": false, "cleanup": "done"})
            ]
        );

        let (read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        passkey.navigated("https://example.com/next", &mut send);
        assert!(!passkey.ending(), "still the relying party's");
        passkey.navigated("https://evil.test/", &mut send);
        assert!(passkey.ending());
        // Taken out even before it said armed, once its authenticator's id is known.
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        assert_eq!(sent.borrow().last().unwrap().1, "WebAuthn.disable");
        let last = sent.borrow().last().unwrap().0;
        let step = passkey.awaited(last).unwrap();
        passkey.answered(step, &json!({"error": {"message": "gone"}}), &mut send);
        drop(passkey);
        assert_eq!(
            lines(read),
            [
                json!({"armed": false, "error": "left"}),
                json!({"outcome": "left", "count": null, "asserted": false, "cleanup": "unconfirmed"})
            ]
        );
    }

    #[test]
    fn a_counter_at_its_ceiling_takes_the_passkey_out() {
        let (_read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        passkey.asserted("A", &json!({"credentialId": "Y3JlZA==", "signCount": 5000}), &mut send);
        assert!(passkey.ending());
        assert_eq!(sent.borrow().last().unwrap().1, "WebAuthn.disable");
    }

    #[test]
    fn a_cleanup_the_queue_took_in_part_is_finished_at_the_next_stop_without_asking_twice() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        // The queue takes one command, then is full.
        let mut room = 1;
        let mut full = |method: &str, params: &str| {
            if room == 0 {
                return None;
            }
            room -= 1;
            send(method, params)
        };
        passkey.end("stopped", &mut full);
        assert!(!passkey.done(), "kept, so a stop still reaches it");
        let next = sent.borrow().len();
        passkey.end("stopped", &mut send);
        let methods: Vec<String> = sent.borrow()[next - 1..].iter().map(|(_, m, _)| m.clone()).collect();
        assert_eq!(methods, ["WebAuthn.clearCredentials", "WebAuthn.removeVirtualAuthenticator", "WebAuthn.disable"]);
        let asked: Vec<u64> = sent.borrow()[next - 1..].iter().map(|(id, _, _)| *id).collect();
        for id in asked {
            let step = passkey.awaited(id).unwrap();
            passkey.answered(step, &json!({"result": {}}), &mut send);
        }
        drop(passkey);
        assert_eq!(lines(read)[1]["cleanup"], "done");
    }

    #[test]
    fn a_stop_before_the_authenticator_is_made_waits_for_it_and_clears_it_too() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(r#"{"mode":"register","rp_id":"example.com"}"#, write).unwrap();
        let (sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        passkey.end("stopped", &mut send);
        assert_eq!(sent.borrow().len(), 2, "nothing more until the authenticator's id is known");
        let step = passkey.awaited(2).unwrap();
        passkey.answered(step, &json!({"result": {"authenticatorId": "A"}}), &mut send);
        let methods: Vec<String> = sent.borrow()[2..].iter().map(|(_, m, _)| m.clone()).collect();
        assert_eq!(methods, ["WebAuthn.clearCredentials", "WebAuthn.removeVirtualAuthenticator", "WebAuthn.disable"]);
        // A registration it made meanwhile is kept.
        let made = json!({"credentialId": "Yw", "rpId": "example.com", "privateKey": "S0VZ", "userHandle": "dQ",
                          "signCount": 1, "isResidentCredential": true});
        passkey.added("A", &made, &mut send);
        let asked: Vec<u64> = sent.borrow()[2..].iter().map(|(id, _, _)| *id).collect();
        for id in asked {
            let step = passkey.awaited(id).unwrap();
            passkey.answered(step, &json!({"result": {}}), &mut send);
        }
        drop(passkey);
        let said = lines(read);
        assert_eq!(
            (said[1]["cleanup"].as_str(), said[1]["credential"]["privateKey"].as_str()),
            (Some("done"), Some("S0VZ"))
        );
    }

    #[test]
    fn one_dropped_after_it_put_something_in_says_its_cleanup_is_unconfirmed() {
        let (read, write) = pipe();
        let mut passkey = Passkey::asked(SIGN_IN, write).unwrap();
        let (_sent, mut send) = recorder();
        passkey.found("S", "https://example.com/", &mut send);
        drop(passkey);
        assert_eq!(lines(read)[1]["cleanup"], "unconfirmed");
        let (read, write) = pipe();
        drop(Passkey::asked(SIGN_IN, write).unwrap());
        assert_eq!(
            lines(read),
            [
                json!({"armed": false, "error": "gone"}),
                json!({"outcome": "gone", "count": null, "asserted": false, "cleanup": "done"})
            ]
        );
    }
}
