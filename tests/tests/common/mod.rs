//! A client of the running admin application for the end-to-end tests: its HTTPS API and its viewer WebSockets,
//! speaking the real wire protocol. The tests are ignored by default; scripts/e2e.sh runs them against a stack started
//! with the bench profile, which `ADMIN_ORIGIN` (default `https://localhost:9444`) and `ADMIN_PASSWORD` locate and
//! unlock. The suites run side by side against that one admin (each test stops only the sessions it started), except
//! the tests in a module named `exclusive`, which change the admin for everyone and run alone.

#![allow(dead_code)]

mod tile_records;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use display_protocol::{Direction, LeaseHolder, Message, VERSION};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

/// The first `Some` that `probe`, evaluated afresh each time, gives in at most `tries` tries `every` apart, or `None`.
/// A macro rather than a function, so the probe may await and may borrow or assign what is around it.
macro_rules! until {
    ($tries:expr, $every:expr, $probe:expr) => {{
        let mut found = None;
        for _ in 0..$tries {
            found = $probe;
            if found.is_some() {
                break;
            }
            tokio::time::sleep($every).await;
        }
        found
    }};
}
// Not every test file polls, as not every one uses every helper (dead_code above).
#[allow(unused_imports)]
pub(crate) use until;

/// The bench stack's names (compose.bench.yaml): its Compose project's admin and controller containers, and its
/// controller's instance, which starts every session resource's name (`<instance>-<id>-<role>`).
pub const ADMIN_CONTAINER: &str = "easi-run-bench-admin-1";
pub const CONTROLLER_CONTAINER: &str = "easi-run-bench-controller-1";
pub const INSTANCE: &str = "easirun-bench";

/// The admin's origin, which must be HTTPS on this host's loopback: the tests accept any certificate there (the
/// bench admin's is self-signed) and send it the admin password, which no other host may receive.
pub fn origin() -> String {
    let origin = std::env::var("ADMIN_ORIGIN").unwrap_or_else(|_| "https://localhost:9444".into());
    let url = reqwest::Url::parse(&origin).unwrap_or_else(|e| panic!("ADMIN_ORIGIN {origin:?}: {e}"));
    let local = url.host_str().is_some_and(|host| loopback(host.trim_start_matches('[').trim_end_matches(']')));
    assert!(
        url.scheme() == "https" && local,
        "ADMIN_ORIGIN {origin:?} is not https on localhost or a loopback address"
    );
    origin
}

fn loopback(host: &str) -> bool {
    host == "localhost" || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The certificate the admin showed on the connection made last (see [`certificate`]).
static CERTIFICATE: Mutex<Option<Vec<u8>>> = Mutex::new(None);

/// The admin's certificate as a new connection sees it now: its identity, which a browser that accepted it holds.
pub async fn certificate() -> Vec<u8> {
    let http = client().pool_max_idle_per_host(0).build().expect("an HTTP client");
    *CERTIFICATE.lock().unwrap() = None;
    http.get(format!("{}/api/status", origin())).send().await.expect("the admin answers");
    CERTIFICATE.lock().unwrap().clone().expect("a certificate shown")
}

/// RFC 4648 base32, as the admin gives the authenticator app's secret.
pub fn base32(text: &str) -> Vec<u8> {
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0u32);
    for c in text.bytes() {
        let value = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".iter().position(|&a| a == c).expect("a base32 character");
        buffer = (buffer << 5) | value as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
        }
    }
    bytes
}

/// The 30-second step an authenticator app's codes are of, now.
pub fn app_step() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() / 30
}

/// The code an authenticator app shows for `secret`, `ahead` 30-second steps from now (RFC 6238, as the app makes it).
pub fn app_code(secret: &[u8], ahead: u64) -> String {
    app_code_at(secret, app_step() + ahead)
}

/// The code an authenticator app shows for `secret` during `step`.
pub fn app_code_at(secret: &[u8], step: u64) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, secret);
    let mac = ring::hmac::sign(&key, &step.to_be_bytes());
    let mac = mac.as_ref();
    let offset = usize::from(mac[19] & 0x0f);
    let value = u32::from_be_bytes(mac[offset..offset + 4].try_into().unwrap()) & 0x7fff_ffff;
    format!("{:06}", value % 1_000_000)
}

/// A software authenticator holding one passkey (P-256), which answers WebAuthn's ceremonies as a browser at
/// `origin` passes them on: `none` attestation, user presence and verification, and a signature counter that moves on
/// at each sign-in.
pub struct Passkey {
    key: ring::signature::EcdsaKeyPair,
    id: Vec<u8>,
    pub counter: u32,
    origin: String,
}

impl Passkey {
    pub fn new(origin: &str) -> Passkey {
        use ring::signature::{ECDSA_P256_SHA256_ASN1_SIGNING, EcdsaKeyPair};
        let random = ring::rand::SystemRandom::new();
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &random).expect("a key");
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref(), &random).expect("the key");
        let id = (0..16).map(|_| rand_u64() as u8).collect();
        Passkey { key, id, counter: 0, origin: origin.to_owned() }
    }

    fn b64(bytes: &[u8]) -> String {
        use base64::Engine;
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    }

    fn client_data(&self, kind: &str, options: &Value) -> Vec<u8> {
        let challenge = options["publicKey"]["challenge"].as_str().expect("a challenge");
        json!({"type": kind, "challenge": challenge, "origin": self.origin, "crossOrigin": false})
            .to_string()
            .into_bytes()
    }

    /// The authenticator data: the RP ID's hash, the flags (present, verified, and attested data when there is any),
    /// and the signature counter, then `attested`.
    fn authenticator_data(&self, rp_id: &str, attested: Option<&[u8]>) -> Vec<u8> {
        let mut data = ring::digest::digest(&ring::digest::SHA256, rp_id.as_bytes()).as_ref().to_vec();
        data.push(0x05 | if attested.is_some() { 0x40 } else { 0 });
        data.extend_from_slice(&self.counter.to_be_bytes());
        data.extend_from_slice(attested.unwrap_or_default());
        data
    }

    /// What `navigator.credentials.create` answers for `options`, as the admin's page sends it.
    pub fn registration(&self, options: &Value) -> Value {
        use ring::signature::KeyPair;
        let rp_id = options["publicKey"]["rp"]["id"].as_str().expect("the RP's id");
        let point = self.key.public_key().as_ref();
        // An AAGUID of zeros, the credential's id, and its public key as a COSE key:
        // {1: 2 (EC2), 3: -7 (ES256), -1: 1 (P-256), -2: x, -3: y}.
        let mut attested = vec![0u8; 16];
        attested.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
        attested.extend_from_slice(&self.id);
        attested.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        attested.extend_from_slice(&point[1..33]);
        attested.extend_from_slice(&[0x22, 0x58, 0x20]);
        attested.extend_from_slice(&point[33..65]);
        let data = self.authenticator_data(rp_id, Some(&attested));
        // {"fmt": "none", "attStmt": {}, "authData": data}, in CBOR.
        let mut object = vec![0xa3, 0x63];
        object.extend_from_slice(b"fmt");
        object.push(0x64);
        object.extend_from_slice(b"none");
        object.push(0x67);
        object.extend_from_slice(b"attStmt");
        object.extend_from_slice(&[0xa0, 0x68]);
        object.extend_from_slice(b"authData");
        object.push(0x59);
        object.extend_from_slice(&(data.len() as u16).to_be_bytes());
        object.extend_from_slice(&data);
        let client_data = self.client_data("webauthn.create", options);
        json!({
            "id": Passkey::b64(&self.id), "rawId": Passkey::b64(&self.id), "type": "public-key",
            "response": {"attestationObject": Passkey::b64(&object), "clientDataJSON": Passkey::b64(&client_data)},
        })
    }

    /// What `navigator.credentials.get` answers for `options`, its counter one up.
    pub fn assertion(&mut self, options: &Value) -> Value {
        self.counter += 1;
        let rp_id = options["publicKey"]["rpId"].as_str().expect("the RP's id");
        let data = self.authenticator_data(rp_id, None);
        let client_data = self.client_data("webauthn.get", options);
        let mut signed = data.clone();
        signed.extend_from_slice(ring::digest::digest(&ring::digest::SHA256, &client_data).as_ref());
        let signature = self.key.sign(&ring::rand::SystemRandom::new(), &signed).expect("a signature");
        json!({
            "id": Passkey::b64(&self.id), "rawId": Passkey::b64(&self.id), "type": "public-key",
            "response": {
                "authenticatorData": Passkey::b64(&data), "clientDataJSON": Passkey::b64(&client_data),
                "signature": Passkey::b64(signature.as_ref()), "userHandle": null,
            },
        })
    }
}

/// Accepts the admin's self-signed certificate, from a loopback host only: these tests talk to a local stack they
/// started, and nothing they reach elsewhere (a redirect, say) is trusted.
#[derive(Debug)]
struct LocalAdmin;

impl rustls::client::danger::ServerCertVerifier for LocalAdmin {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        name: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let local = match name {
            rustls::pki_types::ServerName::DnsName(dns) => dns.as_ref() == "localhost",
            rustls::pki_types::ServerName::IpAddress(ip) => std::net::IpAddr::from(*ip).is_loopback(),
            _ => false,
        };
        if !local {
            return Err(rustls::Error::General(format!("{name:?} is not the local admin")));
        }
        *CERTIFICATE.lock().unwrap() = Some(end_entity.as_ref().to_vec());
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    fn verify_tls13_signature(
        &self,
        _: &[u8],
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }
    // ring, as the admin's own TLS (admin/src/tls.rs), though rustls deprecates it for lacking post-quantum exchange.
    #[allow(deprecated)]
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::ring::default_provider().signature_verification_algorithms.supported_schemes()
    }
}

/// An HTTP client of the admin. It lets an idle connection go after 5 s, well before the admin closes one idle for 300 s
/// (admin/src/server.rs, `HEADERS`): a request sent on it as the admin closes it fails ("error sending request").
/// Whether the admin answers its status now (after a restart, say).
pub async fn answers() -> bool {
    let Ok(http) = client().build() else { return false };
    http.get(format!("{}/api/status", origin())).send().await.is_ok_and(|r| r.status().is_success())
}

fn client() -> reqwest::ClientBuilder {
    reqwest::Client::builder().use_preconfigured_tls(tls()).pool_idle_timeout(Duration::from_secs(5))
}

/// The status the bench's admin answers a request `head` with (no body sent after it), within 10 seconds, over
/// HTTP/1.1.
#[allow(dead_code, reason = "each test crate uses its own part of the helpers")]
pub fn status_of_head(head: &str) -> Option<u16> {
    use std::io::{Read, Write};
    let origin = std::env::var("ADMIN_ORIGIN").unwrap_or_else(|_| "https://localhost:9444".into());
    let address = origin.trim_start_matches("https://").to_owned();
    let host = address.split(':').next()?.to_owned();
    let socket = std::net::TcpStream::connect(&address).ok()?;
    socket.set_read_timeout(Some(Duration::from_secs(10))).ok()?;
    let name = rustls::pki_types::ServerName::try_from(host).ok()?;
    let tls = rustls::ClientConnection::new(Arc::new(tls()), name).ok()?;
    let mut stream = rustls::StreamOwned::new(tls, socket);
    stream.write_all(head.as_bytes()).ok()?;
    let mut answer = [0u8; 64];
    let mut got = 0;
    while got < 12 {
        let n = stream.read(&mut answer[got..]).ok()?;
        if n == 0 {
            break;
        }
        got += n;
    }
    std::str::from_utf8(&answer[..got]).ok()?.split(' ').nth(1)?.parse().ok()
}

fn tls() -> rustls::ClientConfig {
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    let _ = provider.clone().install_default();
    rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_safe_default_protocol_versions()
        .expect("TLS 1.2 and 1.3")
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(LocalAdmin))
        .with_no_client_auth()
}

/// Fixtures more than one test file opens (bench/fixtures, served at `https://fixture.bench/`).
pub const TYPING: &str = "https://fixture.bench/typing.html";
pub const SAVE: &str = "https://fixture.bench/save.html";
pub const UPLOAD: &str = "https://fixture.bench/upload.html";
pub const ARTICLE: &str = "https://fixture.bench/article.html";
pub const TONE: &str = "https://fixture.bench/tone.html";
/// The typing fixture's text field, in output pixels.
pub const FIELD: (u16, u16) = (400, 62 + PAGE_TOP);

/// Where a page starts on the screen: below Chrome's tab strip and toolbar, in output pixels.
pub const PAGE_TOP: u16 = 90;

pub struct Admin {
    pub http: reqwest::Client,
    pub origin: String,
    pub csrf: String,
    pub cookie: String,
    /// The sessions this login started and has not stopped: the only ones its [`Admin::clear`] and its drop stop.
    own: Mutex<Vec<String>>,
}

#[derive(Debug)]
pub struct Refused(pub u16, pub String);

impl Admin {
    /// Logs in, or `None` while the admin is not answering.
    pub async fn try_login() -> Option<Admin> {
        let origin = origin();
        let http = client().build().ok()?;
        http.get(format!("{origin}/api/status")).send().await.ok()?.error_for_status().ok()?;
        Some(Admin::login().await)
    }

    pub async fn login() -> Admin {
        let http = client().build().expect("an HTTP client");
        Admin::open(http, origin()).await.unwrap_or_else(|why| panic!("{why}"))
    }

    /// Logs in with `ADMIN_PASSWORD` through `http`, or says why it could not. The admin checks two passwords at once
    /// and refuses more (429): with the suites running side by side, a refused login tries again, for up to a minute.
    async fn open(http: reqwest::Client, origin: String) -> Result<Admin, String> {
        let password = std::env::var("ADMIN_PASSWORD").map_err(|_| "ADMIN_PASSWORD is not set".to_owned())?;
        let login = async {
            let response = loop {
                let request = http.post(format!("{origin}/api/login")).header("origin", &origin);
                let response =
                    request.json(&json!({"password": password})).send().await.map_err(|e| format!("login: {e}"))?;
                if response.status() != reqwest::StatusCode::TOO_MANY_REQUESTS {
                    break response;
                }
                tokio::time::sleep(Duration::from_millis(100 + rand_u64() % 100)).await;
            };
            if !response.status().is_success() {
                return Err(format!("login refused: {}", response.status()));
            }
            let cookie = session_cookie(&response).ok_or("no session cookie")?;
            let body = response.json::<Value>().await.map_err(|e| format!("the login's json: {e}"))?;
            let csrf = body["csrf"].as_str().ok_or("no csrf token")?.to_owned();
            Ok((cookie, csrf))
        };
        let (cookie, csrf) = tokio::time::timeout(Duration::from_secs(60), login)
            .await
            .map_err(|_| "login: still refused or unanswered after a minute".to_owned())??;
        Ok(Admin { http, origin, csrf, cookie, own: Mutex::default() })
    }

    /// Another login of the same client, from its session cookie and CSRF token.
    pub fn with_login(&self, cookie: String, csrf: String) -> Admin {
        Admin { http: self.http.clone(), origin: self.origin.clone(), csrf, cookie, own: Mutex::default() }
    }

    pub async fn call(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> Result<Value, Refused> {
        let mut request = self
            .http
            .request(method, format!("{}{path}", self.origin))
            .header("origin", &self.origin)
            .header("cookie", &self.cookie)
            .header("x-csrf-token", &self.csrf);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.map_err(|e| Refused(0, e.to_string()))?;
        let status = response.status().as_u16();
        let value = response.json::<Value>().await.unwrap_or(Value::Null);
        if (200..300).contains(&status) { Ok(value) } else { Err(Refused(status, value.to_string())) }
    }

    /// Fetches a download by its ticket, as the admin page's own link does.
    pub async fn download(&self, session: &str, ticket: &[u8]) -> reqwest::Response {
        self.http
            .get(format!("{}/api/sessions/{session}/files/{}", self.origin, URL_SAFE_NO_PAD.encode(ticket)))
            .header("cookie", &self.cookie)
            .header("sec-fetch-site", "same-origin")
            .send()
            .await
            .expect("the download request")
    }

    /// Ends every session this login started and has not stopped (other tests' sessions on the same admin go on).
    pub async fn clear(&self) {
        let own = self.own.lock().unwrap().clone();
        for id in own {
            self.stop(&id).await;
        }
    }

    pub async fn create(&self, url: &str) -> String {
        self.create_with(json!({"url": url, "devtools": false})).await
    }

    /// A session from the full request body (an egress, for one).
    pub async fn create_with(&self, body: Value) -> String {
        self.clear().await;
        // A start through an egress checks it first, which asks the speed test another runs: one that timed out is
        // asked again, twice at most (see [`Admin::egress`]).
        let mut session = self.call(reqwest::Method::POST, "/api/sessions", Some(body.clone())).await;
        for _ in 0..2 {
            if !matches!(&session, Err(Refused(424, why)) if why.contains("proxy-check-timeout")) {
                break;
            }
            session = self.call(reqwest::Method::POST, "/api/sessions", Some(body.clone())).await;
        }
        let session = session.expect("a session");
        let id = session["id"].as_str().expect("an id").to_owned();
        self.own.lock().unwrap().push(id.clone());
        id
    }

    /// Waits until the session's page titled `title` has loaded (its window shows the title): a click before that
    /// reaches no listener.
    pub async fn wait_title(&self, session: &str, title: &str) {
        let shown = format!("{title} - ");
        let loaded =
            |windows: &[Value]| windows.iter().any(|w| w["title"].as_str().is_some_and(|t| t.starts_with(&shown)));
        self.wait_windows(session, &format!("the page {title:?}"), |windows| loaded(windows).then_some(())).await
    }

    /// Polls the windows the agent lists, through transient refusals (an agent not yet attached), until `found` picks
    /// something from them; fails after a minute.
    pub async fn wait_windows<T>(&self, session: &str, what: &str, mut found: impl FnMut(&[Value]) -> Option<T>) -> T {
        let listed = until!(
            120,
            Duration::from_millis(500),
            match self.agent(session, "list_windows", json!({})).await {
                Ok(listed) => found(listed["structuredContent"]["windows"].as_array().map_or(&[], Vec::as_slice)),
                Err(_) => None,
            }
        );
        listed.unwrap_or_else(|| panic!("{what} never showed in the agent's window list"))
    }

    /// A new token named `name`, as an agent holds it; it is never listed.
    pub async fn token(&self, name: &str) -> Agent {
        let created =
            self.call(reqwest::Method::POST, "/api/tokens", Some(json!({"name": name}))).await.expect("a token");
        let token = created["token"].as_str().expect("the token, once").to_owned();
        assert!(token.starts_with("easi_"));
        let listed = self.get("/api/tokens").await.unwrap().to_string();
        assert!(!listed.contains(&token[5..]), "the token is never listed");
        Agent {
            http: self.http.clone(),
            origin: self.origin.clone(),
            token,
            id: created["id"].as_str().unwrap().into(),
        }
    }

    /// Adds an egress, which the admin does only once its check passed. The check asks a speed test that another
    /// runs, through the proxy and within ten seconds: one that timed out is asked again, twice at most, as that
    /// service's delay is none of the admin's.
    pub async fn egress(&self, body: Value) -> Result<Value, Refused> {
        for _ in 0..2 {
            match self.call(reqwest::Method::POST, "/api/egresses", Some(body.clone())).await {
                Err(Refused(_, why)) if why.contains("proxy-check-timeout") => {}
                answered => return answered,
            }
        }
        self.call(reqwest::Method::POST, "/api/egresses", Some(body)).await
    }

    /// The egress `id` checked again, asked anew likewise while the speed test times out.
    pub async fn egress_check(&self, id: &str) -> Value {
        let path = format!("/api/egresses/{id}/check");
        let mut checked = Value::Null;
        for _ in 0..3 {
            checked = self.call(reqwest::Method::POST, &path, None).await.expect("a check");
            if checked["code"] != "proxy-check-timeout" {
                break;
            }
        }
        checked
    }

    /// Deletes every item listed at `/api/{kind}` (`profiles`, `tokens`) whose name `named` picks.
    pub async fn remove_named(&self, kind: &str, named: impl Fn(&str) -> bool) {
        let listed = self.get(&format!("/api/{kind}")).await.unwrap_or_else(|e| panic!("the {kind}: {e:?}"));
        for item in listed[kind].as_array().into_iter().flatten().filter(|i| i["name"].as_str().is_some_and(&named)) {
            let path = format!("/api/{kind}/{}", item["id"].as_str().unwrap());
            self.call(reqwest::Method::DELETE, &path, None).await.unwrap_or_else(|e| panic!("{path}: {e:?}"));
        }
    }

    pub async fn get(&self, path: &str) -> Result<Value, Refused> {
        self.call(reqwest::Method::GET, path, None).await
    }

    /// The sessions the admin started again after it was restarted with them running (its `resume`), once none waits
    /// any more: asked for with this login's password behind it, which opens what was kept of them. They count as this
    /// login's own, so a test that fails leaves none behind.
    pub async fn resumed(&self) -> Vec<Value> {
        let settled = until!(240, Duration::from_millis(500), {
            let runs = self.get("/api/runs").await.expect("the runs");
            (runs["resumes"]["waiting"] == 0).then_some(runs)
        });
        let runs = settled.expect("the sessions that ran never started again");
        assert_eq!(runs["resumes"]["failed"], json!([]), "a session did not start again: {runs}");
        let sessions = self.get("/api/sessions").await.expect("the sessions");
        let again = sessions["sessions"].as_array().expect("a list").iter();
        let again: Vec<Value> =
            again.filter(|s| s["was"].as_array().is_some_and(|was| !was.is_empty())).cloned().collect();
        for session in &again {
            self.adopt(session["id"].as_str().expect("an id"));
        }
        again
    }

    /// Counts a session another principal of this admin started (a token's, a local MCP client's) as this login's own,
    /// so that it is stopped with them if the test fails before stopping it.
    pub fn adopt(&self, session: &str) {
        self.own.lock().unwrap().push(session.to_owned());
    }

    /// Stops a session; once it is gone (stopped now, or not there), this login no longer counts it as its own.
    pub async fn stop(&self, session: &str) {
        let stopped = self.call(reqwest::Method::DELETE, &format!("/api/sessions/{session}"), None).await;
        if matches!(stopped, Ok(_) | Err(Refused(404, _))) {
            self.own.lock().unwrap().retain(|id| id != session);
        }
    }

    pub async fn agent(&self, session: &str, tool: &str, arguments: Value) -> Result<Value, Refused> {
        let body = json!({"tool": tool, "arguments": arguments});
        self.call(reqwest::Method::POST, &format!("/api/sessions/{session}/agent"), Some(body)).await
    }

    pub async fn take_control(&self, session: &str, viewer: &Viewer) -> Result<Value, Refused> {
        let body = json!({"viewer": viewer.token});
        self.call(reqwest::Method::POST, &format!("/api/sessions/{session}/control"), Some(body)).await
    }

    pub async fn give_back(&self, session: &str, viewer: &Viewer) -> Result<Value, Refused> {
        let body = json!({"viewer": viewer.token});
        self.call(reqwest::Method::POST, &format!("/api/sessions/{session}/release"), Some(body)).await
    }

    /// Takes control for `viewer` and waits until it is told it holds it at the epoch granted (it may hold it already,
    /// at an older one: a viewer opened on an idle agent's session); returns that lease epoch.
    pub async fn take(&self, session: &str, viewer: &Viewer) -> u32 {
        // The admin tells a viewer its first lease as it admits it (`Session::admit`): before that, it knows no such
        // viewer.
        viewer.wait_for("the viewer's first lease", |s| s.leases.first().map(|_| ())).await;
        let granted = self.take_control(session, viewer).await.expect("control");
        let epoch = u32::try_from(granted["lease_epoch"].as_u64().expect("the lease epoch")).expect("an epoch");
        let told = until!(200, Duration::from_millis(50), viewer.lease().filter(|l| *l == (epoch, LeaseHolder::You)));
        told.unwrap_or_else(|| panic!("the viewer was never told it holds epoch {epoch} (last: {:?})", viewer.lease()));
        epoch
    }

    /// Gives control back for `viewer` and waits until it is told the agent holds it.
    pub async fn hand_back(&self, session: &str, viewer: &Viewer) {
        self.give_back(session, viewer).await.expect("give back");
        viewer.wait_lease(LeaseHolder::Agent).await;
    }

    /// A session on `url` and a viewer of it (lossless tiles) that takes control once the page titled `title` has
    /// loaded: the session, the viewer, and its lease epoch. The agent reads the title first, so the viewer opens
    /// watching it, as a person does while the agent acts.
    pub async fn hold(&self, url: &str, title: &str) -> (String, Viewer, u32) {
        self.hold_with(json!({"url": url, "devtools": false}), title).await
    }

    /// [`Admin::hold`] from the full request body.
    pub async fn hold_with(&self, body: Value, title: &str) -> (String, Viewer, u32) {
        let session = self.create_with(body).await;
        self.wait_title(&session, title).await;
        let viewer = self.watch(&session, 0).await;
        viewer.wait_lease(LeaseHolder::Agent).await;
        let held = self.take(&session, &viewer).await;
        (session, viewer, held)
    }

    /// Opens a viewer WebSocket and says hello (lossless tiles only unless `codecs` says otherwise). It acknowledges
    /// every video, tiles and cursor message as it arrives, as the web client does, unless told to withhold them.
    /// A WebSocket to the admin at `path`, as this login.
    pub async fn socket(
        &self,
        path: &str,
    ) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
        self.try_socket(path).await.expect("a WebSocket")
    }

    /// A WebSocket at `path`, or why it did not open (a refusal's status among others).
    pub async fn try_socket(
        &self,
        path: &str,
    ) -> Result<
        tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
        tokio_tungstenite::tungstenite::Error,
    > {
        let url = format!("{}{path}", self.origin.replacen("https", "wss", 1));
        let mut request = url.into_client_request().expect("a request");
        request.headers_mut().insert("origin", self.origin.parse().expect("origin"));
        request.headers_mut().insert("cookie", self.cookie.parse().expect("cookie"));
        let connector = tokio_tungstenite::Connector::Rustls(Arc::new(tls()));
        let (socket, _) =
            tokio_tungstenite::connect_async_tls_with_config(request, None, false, Some(connector)).await?;
        Ok(socket)
    }

    pub async fn watch(&self, session: &str, codecs: u8) -> Viewer {
        let token = format!("{:016x}{:016x}", rand_u64(), rand_u64().rotate_left(17) ^ session.len() as u64);
        let url = format!("{}/ws/sessions/{session}?viewer={token}", self.origin.replacen("https", "wss", 1));
        let mut request = url.into_client_request().expect("a request");
        request.headers_mut().insert("origin", self.origin.parse().expect("origin"));
        request.headers_mut().insert("cookie", self.cookie.parse().expect("cookie"));
        let connector = tokio_tungstenite::Connector::Rustls(Arc::new(tls()));
        let (socket, _) = tokio_tungstenite::connect_async_tls_with_config(request, None, false, Some(connector))
            .await
            .expect("the viewer WebSocket");
        let (mut tx, mut rx) = socket.split();
        let state = Arc::new(Mutex::new(Seen::default()));
        let (out_tx, mut out_rx) = mpsc::channel::<Vec<u8>>(64);
        let seen = state.clone();
        let paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pause = paused.clone();
        let withheld = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let withhold = withheld.clone();
        tokio::spawn(async move {
            // The newest media revision received, and the newest acknowledged.
            let (mut received, mut acknowledged) = (0u64, 0u64);
            loop {
                while pause.load(std::sync::atomic::Ordering::Relaxed) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                if received > acknowledged && !withhold.load(std::sync::atomic::Ordering::Relaxed) {
                    let ack = Message::MediaAck { revision: received }.encode();
                    if tx.send(tungstenite::Message::Binary(ack.into())).await.is_err() {
                        break;
                    }
                    acknowledged = received;
                }
                tokio::select! {
                    frame = rx.next() => match frame {
                        Some(Ok(tungstenite::Message::Binary(bytes))) => {
                            // Decoded while holding the lock: a message that does not decode panics this task and
                            // poisons `seen`, so every later read of what the viewer saw fails instead of finding
                            // nothing (a check that nothing arrived would otherwise pass).
                            let mut seen = seen.lock().unwrap();
                            let message = Message::decode(&bytes, Direction::ServerToClient);
                            let message = message.expect("a valid server message");
                            if let Some(revision) = message.media_revision() {
                                received = revision;
                            }
                            seen.record(message);
                        }
                        Some(Ok(_)) => {}
                        _ => break,
                    },
                    outgoing = out_rx.recv() => match outgoing {
                        Some(bytes) => if tx.send(tungstenite::Message::Binary(bytes.into())).await.is_err() { break },
                        None => { let _ = tx.send(tungstenite::Message::Close(None)).await; break; }
                    },
                    // Acknowledgements withheld go out soon after they no longer are, media or not.
                    _ = tokio::time::sleep(Duration::from_millis(20)), if received > acknowledged => {}
                }
            }
            // However it ended: the stream closed, or a write to it failed first.
            seen.lock().unwrap().closed = true;
        });
        let viewer = Viewer { token, out: out_tx, seen: state, paused, withheld };
        viewer.send(Message::Hello { version: VERSION, codecs }).await;
        viewer
    }
}

impl Admin {
    /// Opens a viewer as [`Admin::watch`] does and leaves control to the agent: a viewer opened on a session nobody holds
    /// whose agent has not acted lately holds control at once, and this one gives it back, so the agent may act while
    /// it watches (from before the page loads, say).
    pub async fn watch_leaving_control(&self, session: &str, codecs: u8) -> Viewer {
        let viewer = self.watch(session, codecs).await;
        let first = viewer.wait_for("the viewer's first lease", |s| s.leases.first().map(|l| l.1)).await;
        if first == LeaseHolder::You {
            self.hand_back(session, &viewer).await;
        }
        viewer
    }
}

/// A login stops the sessions it started and has not stopped when it goes (a test that failed midway leaves some), so
/// none stays to hold a place of the admin's session limit, which the suites running beside it share.
impl Drop for Admin {
    fn drop(&mut self) {
        let own = std::mem::take(self.own.get_mut().unwrap_or_else(std::sync::PoisonError::into_inner));
        if own.is_empty() {
            return;
        }
        let origin = self.origin.clone();
        // The test's runtime may be unwinding, and drop cannot await on it anyway: stop them from a runtime of their
        // own, without panicking (which would abort a run that is unwinding), and with a login of their own, since this
        // one may have ended (logged out, or by the second step). That login starts nothing, so its own drop is idle.
        let _ = std::thread::spawn(move || {
            let Ok(runtime) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
            let Ok(http) = client().timeout(Duration::from_secs(60)).build() else {
                return;
            };
            runtime.block_on(async move {
                if let Ok(admin) = Admin::open(http, origin).await {
                    for id in own {
                        admin.stop(&id).await;
                    }
                }
            });
        })
        .join();
    }
}

/// The admin's session cookie (`__Host-display=...`) a response sets, if it sets one.
pub fn session_cookie(response: &reqwest::Response) -> Option<String> {
    let mut cookies = response.headers().get_all("set-cookie").iter().filter_map(|v| v.to_str().ok());
    cookies.find_map(|v| v.split(';').next().filter(|c| c.starts_with("__Host-display="))).map(str::to_owned)
}

/// An agent holding a token: requests carry it and nothing else (no cookie, no CSRF token, no Origin).
#[derive(Clone)]
pub struct Agent {
    pub http: reqwest::Client,
    pub origin: String,
    pub token: String,
    pub id: String,
}

impl Agent {
    /// A request to the agent API with the token: its status and answer.
    pub async fn rest(&self, method: reqwest::Method, path: &str, body: Option<Value>) -> (reqwest::StatusCode, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.origin)).bearer_auth(&self.token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.expect("the agent API answers");
        let status = response.status();
        (status, response.json().await.unwrap_or(Value::Null))
    }
}

fn rand_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64);
    h.finish()
}

#[derive(Default)]
pub struct Seen {
    /// What the page shows of the session beyond its screen, as last told.
    pub session_state: Option<Value>,
    /// What its containers use, as last told.
    pub usage: Option<Value>,
    pub lease: Option<(u32, LeaseHolder)>,
    /// Every lease the viewer was told, in order.
    pub leases: Vec<(u32, LeaseHolder)>,
    pub configs: u32,
    pub closed: bool,
    /// Text the browser copied to this viewer, with its lease epoch.
    pub copied: Vec<(u32, String)>,
    /// Downloads offered to this viewer: lease epoch, file, name, size; their tickets: lease epoch, file, ticket; and
    /// their ends: file, size (or none: gone).
    pub offers: Vec<(u32, u32, String, Option<u64>)>,
    pub links: Vec<(u32, u32, [u8; display_protocol::FILE_TICKET])>,
    pub ends: Vec<(u32, Option<u64>)>,
    /// Pieces of downloads that reached this WebSocket (none should: they go to the download endpoint).
    pub pieces: u32,
    /// File chooser requests: lease epoch, request.
    pub requests: Vec<(u32, u32)>,
    /// Upload acknowledgements (upload, bytes) and results (upload, stored).
    pub acks: Vec<(u32, u64)>,
    pub uploaded: Vec<(u32, bool)>,
    /// Every media, sound, and configuration message, in arrival order.
    pub log: Vec<(std::time::Instant, Message)>,
    /// The direct path's offers, and the generations its media moved to and fell back from, as the WebSocket said,
    /// each with the length the log had then.
    pub udp_offers: Vec<(u32, [u8; 32], String)>,
    pub moved: Vec<(u32, usize)>,
    pub fell_back: Vec<(u32, usize)>,
    /// Media and sound messages that came over the direct path.
    pub direct: u32,
}

impl Seen {
    pub fn record(&mut self, message: Message) {
        if matches!(
            message,
            Message::Config { .. }
                | Message::Tiles { .. }
                | Message::Moved { .. }
                | Message::Video { .. }
                | Message::Cursor { .. }
                | Message::Audio { .. }
        ) {
            if matches!(message, Message::Config { .. }) {
                self.configs += 1;
            }
            // Kept as it came: a picture is not copied to be kept.
            self.log.push((std::time::Instant::now(), message));
            return;
        }
        match message {
            Message::Lease { lease_epoch, holder } => {
                self.lease = Some((lease_epoch, holder));
                self.leases.push((lease_epoch, holder));
            }
            Message::Copied { lease_epoch, text } => self.copied.push((lease_epoch, text)),
            Message::FileOffer { lease_epoch, file, size, name } => self.offers.push((lease_epoch, file, name, size)),
            Message::FileLink { lease_epoch, file, ticket } => self.links.push((lease_epoch, file, ticket)),
            Message::FileEnd { file, size, .. } => self.ends.push((file, Some(size))),
            Message::FileGone { file, .. } => self.ends.push((file, None)),
            Message::FileData { .. } => self.pieces += 1,
            Message::FileRequest { lease_epoch, request, .. } => self.requests.push((lease_epoch, request)),
            Message::UploadAck { upload, received, .. } => self.acks.push((upload, received)),
            Message::UploadDone { upload, stored, .. } => self.uploaded.push((upload, stored)),
            Message::UdpOffer { generation, cert_sha256, url } => self.udp_offers.push((generation, cert_sha256, url)),
            Message::MediaMoved { generation } => self.moved.push((generation, self.log.len())),
            Message::SessionState { json } => self.session_state = serde_json::from_str(&json).ok(),
            Message::SessionUsage { json } => self.usage = serde_json::from_str(&json).ok(),
            Message::MediaFallback { generation } => self.fell_back.push((generation, self.log.len())),
            _ => {}
        }
    }
}

pub struct Viewer {
    pub token: String,
    out: mpsc::Sender<Vec<u8>>,
    pub seen: Arc<Mutex<Seen>>,
    /// While set, the viewer stops reading its socket, as a slow client would.
    pub paused: Arc<std::sync::atomic::AtomicBool>,
    /// While set, the viewer reads its socket but acknowledges no media, as a client whose acknowledgements are held up
    /// on the way would; the newest is acknowledged as soon as it is cleared.
    pub withheld: Arc<std::sync::atomic::AtomicBool>,
}

impl Viewer {
    /// Sends bytes as they are, valid protocol or not.
    pub async fn send_raw(&self, bytes: Vec<u8>) {
        self.out.send(bytes).await.expect("the viewer is open");
    }

    pub async fn send(&self, message: Message) {
        self.out.send(message.encode()).await.expect("the viewer is open");
    }

    pub fn lease(&self) -> Option<(u32, LeaseHolder)> {
        self.seen.lock().unwrap().lease
    }

    /// Waits until the viewer has been told `holder`, and returns that lease epoch.
    pub async fn wait_lease(&self, holder: LeaseHolder) -> u32 {
        let told = until!(200, Duration::from_millis(50), self.lease().filter(|l| l.1 == holder).map(|l| l.0));
        told.unwrap_or_else(|| panic!("the viewer was never told {holder:?} (last: {:?})", self.lease()))
    }

    /// Waits until `found` picks something from what the viewer has seen; fails after ten seconds.
    pub async fn wait_for<T>(&self, what: &str, mut found: impl FnMut(&Seen) -> Option<T>) -> T {
        let arrived = until!(200, Duration::from_millis(50), found(&self.seen.lock().unwrap()));
        arrived.unwrap_or_else(|| panic!("{what} never arrived"))
    }

    /// Types text through physical keys of the US layout (letters, digits, `-`).
    pub async fn type_keys(&self, epoch: u32, text: &str) {
        for c in text.chars() {
            let (code, shift) = us_key(c).expect("a typeable character");
            let shifted = [display_protocol::keys::LEFTSHIFT, code];
            self.chord(epoch, if shift { &shifted } else { &shifted[1..] }).await;
        }
    }

    /// Presses `keys` in order and releases them in reverse, at once.
    pub async fn chord(&self, epoch: u32, keys: &[u16]) {
        for &key in keys {
            self.key(epoch, key, true).await;
        }
        for &key in keys.iter().rev() {
            self.key(epoch, key, false).await;
        }
    }

    pub async fn key(&self, epoch: u32, code: u16, down: bool) {
        let kind = if down { display_protocol::KeyKind::Down } else { display_protocol::KeyKind::Up };
        self.send(Message::Key { lease_epoch: epoch, kind, code, text: String::new() }).await;
    }

    pub async fn click(&self, epoch: u32, x: u16, y: u16) {
        use display_protocol::PointerKind;
        for kind in [PointerKind::Move, PointerKind::Down, PointerKind::Up] {
            self.pointer(epoch, kind, x, y).await;
        }
    }

    /// Clicks at (`x`, `y`) until `ready` holds of what the viewer has seen, at most `attempts` times, giving each click
    /// three seconds; whether it came to hold.
    pub async fn click_until(
        &self,
        epoch: u32,
        (x, y): (u16, u16),
        attempts: usize,
        ready: impl Fn(&Seen) -> bool,
    ) -> bool {
        for _ in 0..attempts {
            self.click(epoch, x, y).await;
            if until!(60, Duration::from_millis(50), ready(&self.seen.lock().unwrap()).then_some(())).is_some() {
                return true;
            }
        }
        false
    }

    /// The pointer's `kind` of event at (`x`, `y`), with no button.
    pub async fn pointer(&self, epoch: u32, kind: display_protocol::PointerKind, x: u16, y: u16) {
        self.send(Message::Pointer { lease_epoch: epoch, kind, button: 0, x, y }).await;
    }

    /// Every video payload received, in order: an Annex B stream (H.264) or a low-overhead OBU stream (AV1).
    pub fn video(&self) -> Vec<u8> {
        let seen = self.seen.lock().unwrap();
        let mut video = Vec::new();
        for (_, message) in &seen.log {
            if let Message::Video { payload, .. } = message {
                video.extend_from_slice(payload);
            }
        }
        video
    }

    /// Every sound packet received, in order, with its arrival time and timestamp.
    pub fn audio(&self) -> Vec<(std::time::Instant, u64, Vec<u8>)> {
        let seen = self.seen.lock().unwrap();
        seen.log
            .iter()
            .filter_map(|(t, m)| match m {
                Message::Audio { timestamp_us, payload } => Some((*t, *timestamp_us, payload.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn log(&self) -> Vec<(std::time::Instant, Message)> {
        self.seen.lock().unwrap().log.clone()
    }

    /// What `look` finds in the log where it is: a count, a time or a picture put together from it, with no copy of
    /// the media it holds. The log is held meanwhile: `look` waits for nothing.
    pub fn look<T>(&self, look: impl FnOnce(&[(std::time::Instant, Message)]) -> T) -> T {
        look(&self.seen.lock().unwrap().log)
    }

    /// How many messages the log holds, without copying them.
    pub fn logged(&self) -> usize {
        self.seen.lock().unwrap().log.len()
    }

    /// How many sound packets came, without copying them.
    pub fn sounds(&self) -> usize {
        self.seen.lock().unwrap().log.iter().filter(|(_, m)| matches!(m, Message::Audio { .. })).count()
    }

    /// Whether lossless tiles arrived after the first `from` messages of the log: the screen was redrawn.
    pub fn redrew(&self, from: usize) -> bool {
        self.seen.lock().unwrap().log.iter().skip(from).any(|(_, m)| matches!(m, Message::Tiles { .. }))
    }

    pub async fn close(self) {
        drop(self.out);
    }
}

fn us_key(c: char) -> Option<(u16, bool)> {
    display_protocol::keys::US_ROWS.iter().find_map(|(start, plain, shifted)| {
        let found = |row: &str, shift| row.find(c).map(|i| (start + i as u16, shift));
        found(plain, false).or_else(|| found(shifted, true))
    })
}

/// Runs the Docker CLI; whether it succeeded, and its standard output followed by its standard error.
pub fn docker(args: &[&str]) -> (bool, String) {
    let output = std::process::Command::new("docker").args(args).output().expect("docker runs");
    let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stderr));
    (output.status.success(), text)
}

/// The cgroup (v2) directory of the running `container`, found through its main process (where Docker puts it depends
/// on its cgroup driver). It stays the container's for as long as it runs: what reads it often asks Docker once.
pub fn cgroup(container: &str) -> std::path::PathBuf {
    let (ok, pid) = docker(&["inspect", "-f", "{{.State.Pid}}", container]);
    assert!(ok, "docker inspect {container}: {pid}");
    let cgroup = std::fs::read_to_string(format!("/proc/{}/cgroup", pid.trim())).expect("the container's cgroup");
    let path = cgroup.trim().strip_prefix("0::").expect("a cgroup v2 path");
    format!("/sys/fs/cgroup{path}").into()
}

/// The contents of `file` in the cgroup of the running `container`.
pub fn cgroup_file(container: &str, file: &str) -> String {
    std::fs::read_to_string(cgroup(container).join(file)).unwrap_or_else(|e| panic!("{container}'s {file}: {e}"))
}

/// An empty directory `name` under the test's temporary directory, writable by every uid so a tools container's own
/// can write there too.
pub fn scratch(name: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o777)).expect("an open scratch directory");
    dir
}

/// Runs `args` in the tools image (ffmpeg; bench/tools, which scripts/e2e.sh builds) without a network, with `dir` (a
/// [`scratch`] directory) at `/d`. A missing image fails at once rather than being looked for in a registry.
pub fn tools(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new("docker")
        .args(["run", "--rm", "--pull", "never", "--network", "none", "-v"])
        .arg(format!("{}:/d", dir.display()))
        .arg("easi-run/tools:dev")
        .args(args)
        .output()
        .expect("docker runs the tools image")
}

/// The RGB pixels of each rectangle of a `Tiles` message, which must be valid (see [`tile_records::decode`]).
pub fn tiles(rects: &[display_protocol::Rect], raw_len: u32, data: &[u8]) -> Vec<Vec<u8>> {
    tile_records::decode(rects, raw_len, data).expect("tile records that inflate to their declared length and decode")
}

/// The pixels of `area` that none of `rects` covers.
pub fn uncovered<'a>(
    area: &display_protocol::Rect,
    rects: impl IntoIterator<Item = &'a display_protocol::Rect>,
) -> usize {
    let width = usize::from(area.w);
    let mut covered = vec![false; width * usize::from(area.h)];
    for r in rects {
        let (left, right) = (r.x.max(area.x), (r.x + r.w).min(area.x + area.w));
        for y in r.y.max(area.y)..(r.y + r.h).min(area.y + area.h) {
            let row = usize::from(y - area.y) * width;
            if left < right {
                covered[row + usize::from(left - area.x)..row + usize::from(right - area.x)].fill(true);
            }
        }
    }
    covered.into_iter().filter(|c| !c).count()
}

/// The pid and window id of the first window the agent lists, for [`Admin::wait_windows`], once the driver found them
/// by the window's own (its size with them): for a moment after a page opens it lists the window under a number of its
/// own, which its window tools do not take, and the admin can then only give it the browser's process.
pub fn first_window(windows: &[Value]) -> Option<(u64, u64)> {
    let w = windows.first()?;
    w["width"].as_u64().filter(|&width| width > 0)?;
    Some((w["pid"].as_u64()?, w["window_id"].as_u64()?))
}

/// A batch that runs about `seconds` on the agent (at most 60, what the driver gives one) and acts on nothing: hovers of
/// no window two seconds apart (the longest pause between steps), which move the agent's drawn cursor alone.
pub fn pause(seconds: u64) -> Value {
    let steps = (seconds.clamp(2, 60) / 2) as usize;
    let hover = json!({"tool": "hover", "args": {"x": 1, "y": 1}});
    json!({"steps": vec![hover; steps + 1], "delay_ms": 2000})
}

/// The first element of the window `(pid, window)`, or of another window of its process (a browser's prompt is a window
/// of its own), whose role names `role` (`button` for a push button) and whose label is `label`, as the agent reads it.
pub async fn element(
    admin: &Admin,
    session: &str,
    (pid, window): (u64, u64),
    role: &str,
    label: &str,
) -> Option<Value> {
    let listed = admin.agent(session, "list_windows", json!({"pid": pid})).await.ok()?;
    let others = listed["structuredContent"]["windows"].as_array().cloned().unwrap_or_default();
    let windows =
        std::iter::once(window).chain(others.iter().filter_map(|w| w["window_id"].as_u64()).filter(|&w| w != window));
    for window in windows {
        let read = json!({"pid": pid, "window_id": window, "query": label, "include_screenshot": false, "tree_format": "both"});
        let Ok(read) = admin.agent(session, "get_window_state", read).await else { continue };
        let elements = read["structuredContent"]["elements"].as_array().cloned().unwrap_or_default();
        let named = |e: &Value| e["role"].as_str().is_some_and(|r| r.contains(role)) && e["label"] == label;
        if let Some(found) = elements.into_iter().find(named) {
            return Some(found);
        }
    }
    None
}

/// The counter `name` in [`counts`], when it is there.
pub fn count(counters: &str, name: &str) -> Option<u32> {
    counters.split_whitespace().skip_while(|w| *w != name).nth(1).and_then(|n| n.trim_matches('"').parse().ok())
}

/// The typing fixture's input counters (`moves N clicks N ...`), as the agent reads them, or the page's whole text
/// without them.
pub async fn counts(admin: &Admin, session: &str) -> String {
    let text = page_text(admin, session).await;
    text.lines().find(|l| l.contains("moves ")).map_or_else(|| text.clone(), |l| l.trim().to_owned())
}

/// The agent presses Ctrl+`key` in `window`, which it answers without an error, and the page then counts more than
/// `before` keys.
pub async fn agent_ctrl(admin: &Admin, session: &str, (pid, window): (u64, u64), key: &str, before: u32) {
    let keys = json!({"pid": pid, "window_id": window, "keys": ["ctrl", key]});
    let pressed = admin.agent(session, "hotkey", keys).await;
    assert!(pressed.as_ref().is_ok_and(|r| r["isError"] != json!(true)), "the agent's Ctrl+{key}: {pressed:?}");
    // The hotkey returns once the keys are injected; the page counts them a little later.
    let mut counted = String::new();
    let reached = until!(20, Duration::from_millis(500), {
        counted = counts(admin, session).await;
        count(&counted, "keys").is_some_and(|n| n > before).then_some(())
    });
    assert!(reached.is_some(), "the agent's keys did not reach the page: {counted}");
}

/// The text of the session's page, as the agent reads it.
pub async fn page_text(admin: &Admin, session: &str) -> String {
    let text = until!(60, Duration::from_millis(500), {
        let (pid, window) = admin.wait_windows(session, "the page's window", first_window).await;
        let state = admin.agent(session, "get_window_state", json!({"pid": pid, "window_id": window})).await;
        state.ok().and_then(|state| state["structuredContent"]["tree_markdown"].as_str().map(str::to_owned))
    });
    text.unwrap_or_else(|| panic!("the agent never read the page"))
}

/// A chat's MCP client in its runner, as `user`: `requests` in order, and their answers.
pub fn mcp(container: &str, user: &str, requests: &[Value]) -> Vec<Value> {
    let mut child = std::process::Command::new("docker")
        .args(["exec", "-i", "-u", user, container, "/usr/local/bin/runner-mcp"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("docker runs");
    let mut stdin = child.stdin.take().unwrap();
    for request in requests {
        std::io::Write::write_fmt(&mut stdin, format_args!("{request}\n")).unwrap();
    }
    std::io::Write::flush(&mut stdin).unwrap();
    // Open until every answer came: the relay closes soon after its input ends. One refused gets none, and ends here.
    let stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let answers: Vec<Value> = std::io::BufRead::lines(stdout)
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_str(&line).ok())
        .take(requests.len())
        .collect();
    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    answers
}

/// The screen as a viewer's lossless tiles show it at one moment, to read many pixels of: a message of tiles is
/// decoded once, however many of its pixels are read. It holds the viewer's log, which nothing is added to meanwhile:
/// it is let go before anything is waited for.
pub struct Screen<'a> {
    seen: std::sync::MutexGuard<'a, Seen>,
    decoded: std::cell::RefCell<std::collections::HashMap<usize, Vec<Vec<u8>>>>,
}

pub fn screen(viewer: &Viewer) -> Screen<'_> {
    Screen { seen: viewer.seen.lock().unwrap(), decoded: Default::default() }
}

impl Screen<'_> {
    /// The pixel at `(x, y)`, as the newest lossless tile over it shows it.
    pub fn pixel(&self, (x, y): (u16, u16)) -> Option<[u8; 3]> {
        self.seen.log.iter().enumerate().rev().find_map(|(n, (_, message))| {
            let Message::Tiles { rects, raw_len, data, .. } = message else { return None };
            let at = rects.iter().position(|r| r.x <= x && x < r.x + r.w && r.y <= y && y < r.y + r.h)?;
            let rect = rects[at];
            let mut decoded = self.decoded.borrow_mut();
            let rgb = &decoded.entry(n).or_insert_with(|| tiles(rects, *raw_len, data))[at];
            let i = 3 * (usize::from(y - rect.y) * usize::from(rect.w) + usize::from(x - rect.x));
            Some([rgb[i], rgb[i + 1], rgb[i + 2]])
        })
    }
}

/// The screen's pixel at `(x, y)`, as the newest lossless tile over it shows it.
pub fn pixel(viewer: &Viewer, at: (u16, u16)) -> Option<[u8; 3]> {
    screen(viewer).pixel(at)
}

/// A replay segment's records, as admin/src/replay.rs writes them: when (from the recording's start), kind, bytes.
pub fn replay_records(data: &[u8]) -> Vec<(u32, u8, Vec<u8>)> {
    let mut found = Vec::new();
    let mut at = 0;
    while at + 9 <= data.len() {
        let t = u32::from_be_bytes(data[at..at + 4].try_into().unwrap());
        let kind = data[at + 4];
        let length = u32::from_be_bytes(data[at + 5..at + 9].try_into().unwrap()) as usize;
        found.push((t, kind, data[at + 9..at + 9 + length].to_vec()));
        at += 9 + length;
    }
    assert_eq!(at, data.len(), "whole records");
    found
}

pub fn answer(answers: &[Value], id: i64) -> Value {
    answers.iter().find(|a| a["id"] == id).unwrap_or_else(|| panic!("no answer {id} in {answers:?}"))["result"].clone()
}

pub fn call(id: i64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}
