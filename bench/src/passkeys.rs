//! The passkey fixtures (bench profile only), for the end-to-end tests of agents' passkeys (`tests/tests/agents.rs`):
//!
//! - a relying party at `fixture.bench` ([`site`]), whose page (`/passkey.html`) registers a passkey and signs in with
//!   one, each verified here with webauthn-rs as a real site would (its signature, its origin, its counter moving on),
//!   and says what it verified;
//! - a passkey vault as `docs/passkeys.md` describes one ([`vault`]), on the admin's network only (never the
//!   browsers'), with a certificate made at start whose PEM it writes for the admin to trust, keeping passkeys in
//!   memory: every token may list, get and register, the bearer [`VAULT_TOKEN`] calls it, and `/debug/keys` gives the
//!   tests the private keys it holds, to look for them where they must never be.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use webauthn_rs::prelude::*;

/// The bearer the bench admin calls the vault with (`compose.bench.yaml`).
pub const VAULT_TOKEN: &str = "bench-vault-token";
/// Where the vault writes its certificate, for the admin (`ADMIN_PASSKEY_VAULT_CA`).
pub const VAULT_CERT: &str = "/run/vault/cert.pem";
/// The vault's name on the admin's network.
pub const VAULT_NAME: &str = "passkey-vault";

/// The relying party: its users' passkeys and the ceremonies under way, each by user name.
#[derive(Default)]
pub struct Site {
    passkeys: HashMap<String, (Uuid, Vec<Passkey>)>,
    registering: HashMap<String, PasskeyRegistration>,
    signing: HashMap<String, PasskeyAuthentication>,
}

pub type Shared = Arc<Mutex<Site>>;

fn webauthn() -> Webauthn {
    let origin = Url::parse("https://fixture.bench").expect("an origin");
    WebauthnBuilder::new("fixture.bench", &origin).and_then(|b| b.rp_name("fixture").build()).expect("a relying party")
}

fn refused(why: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": why.to_string()}))).into_response()
}

#[derive(serde::Deserialize)]
pub struct Named {
    name: String,
}

#[derive(serde::Deserialize)]
pub struct Registered {
    name: String,
    credential: RegisterPublicKeyCredential,
}

#[derive(serde::Deserialize)]
pub struct Signed {
    name: String,
    credential: PublicKeyCredential,
}

/// The routes of the relying party, under `/webauthn/`.
pub fn site() -> axum::Router {
    let shared = Shared::default();
    axum::Router::new()
        .route("/webauthn/register/start", axum::routing::post(register_start))
        .route("/webauthn/register/finish", axum::routing::post(register_finish))
        .route("/webauthn/login/start", axum::routing::post(login_start))
        .route("/webauthn/login/finish", axum::routing::post(login_finish))
        .with_state(shared)
}

async fn register_start(State(site): State<Shared>, Json(Named { name }): Json<Named>) -> Response {
    let mut site = site.lock().unwrap();
    let (user, known) = site.passkeys.get(&name).map_or((Uuid::new_v4(), Vec::new()), |(user, passkeys)| {
        (*user, passkeys.iter().map(|p| p.cred_id().clone()).collect())
    });
    match webauthn().start_passkey_registration(user, &name, &name, Some(known)) {
        Ok((mut options, state)) => {
            // ES256 first, as most sites ask (webauthn-rs 0.6.3 puts it last): a browser's authenticator makes the
            // first kind it can, and the vault takes ES256 alone.
            options.public_key.pub_key_cred_params.sort_by_key(|param| param.alg != COSEAlgorithm::ES256 as i64);
            site.registering.insert(name.clone(), state);
            site.passkeys.entry(name).or_insert((user, Vec::new()));
            Json(options).into_response()
        }
        Err(why) => refused(why),
    }
}

async fn register_finish(State(site): State<Shared>, Json(asked): Json<Registered>) -> Response {
    let mut site = site.lock().unwrap();
    let Some(state) = site.registering.remove(&asked.name) else { return refused("no registration under way") };
    match webauthn().finish_passkey_registration(&asked.credential, &state) {
        Ok(passkey) => {
            let id =
                base64::engine::Engine::encode(&base64::engine::general_purpose::URL_SAFE_NO_PAD, passkey.cred_id());
            site.passkeys.entry(asked.name.clone()).or_insert((Uuid::new_v4(), Vec::new())).1.push(passkey);
            println!("passkey site: registered {id} for {}", asked.name);
            Json(json!({"registered": asked.name, "credential_id": id})).into_response()
        }
        Err(why) => refused(why),
    }
}

async fn login_start(State(site): State<Shared>, Json(Named { name }): Json<Named>) -> Response {
    let mut site = site.lock().unwrap();
    let passkeys = site.passkeys.get(&name).map(|(_, passkeys)| passkeys.clone()).unwrap_or_default();
    if passkeys.is_empty() {
        return refused("no passkey registered for this user");
    }
    match webauthn().start_passkey_authentication(&passkeys) {
        Ok((options, state)) => {
            site.signing.insert(name, state);
            Json(options).into_response()
        }
        Err(why) => refused(why),
    }
}

async fn login_finish(State(site): State<Shared>, Json(asked): Json<Signed>) -> Response {
    let mut site = site.lock().unwrap();
    let Some(state) = site.signing.remove(&asked.name) else { return refused("no sign-in under way") };
    // A counter that did not move on is refused here, as a site that watches for cloned passkeys refuses it.
    match webauthn().finish_passkey_authentication(&asked.credential, &state) {
        Ok(result) => {
            if let Some((_, passkeys)) = site.passkeys.get_mut(&asked.name) {
                for passkey in passkeys.iter_mut() {
                    passkey.update_credential(&result);
                }
            }
            println!("passkey site: {} signed in, counter {}", asked.name, result.counter());
            Json(json!({"signed_in": asked.name, "counter": result.counter()})).into_response()
        }
        Err(why) => refused(why),
    }
}

/// The vault's passkeys, each under the id it gave, with the token that saved it.
#[derive(Default)]
pub struct Vault {
    records: Vec<(String, Value)>,
}

pub type SharedVault = Arc<Mutex<Vault>>;

fn authorized(headers: &HeaderMap) -> bool {
    headers.get("authorization").and_then(|v| v.to_str().ok()) == Some(&format!("Bearer {VAULT_TOKEN}"))
}

fn unauthorized() -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({"error": "bad bearer"}))).into_response()
}

/// The routes of the vault: the three of the contract, and the tests' `/debug/keys`.
pub fn vault() -> axum::Router {
    axum::Router::new()
        .route("/v1/passkeys/list", axum::routing::post(vault_list))
        .route("/v1/passkeys/get", axum::routing::post(vault_get))
        .route("/v1/passkeys/save", axum::routing::post(vault_save))
        .route("/debug/keys", axum::routing::get(vault_keys))
        .with_state(SharedVault::default())
}

async fn vault_list(State(vault): State<SharedVault>, headers: HeaderMap, Json(asked): Json<Value>) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let vault = vault.lock().unwrap();
    let credentials: Vec<Value> = vault
        .records
        .iter()
        .filter(|(_, record)| record["rp_id"] == asked["rp_id"])
        .map(|(id, record)| json!({"id": id, "user_name": record["user_name"]}))
        .collect();
    Json(json!({"credentials": credentials, "register": true})).into_response()
}

async fn vault_get(State(vault): State<SharedVault>, headers: HeaderMap, Json(asked): Json<Value>) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let vault = vault.lock().unwrap();
    let found = vault.records.iter().find(|(id, record)| asked["id"] == **id && record["rp_id"] == asked["rp_id"]);
    match found {
        Some((_, record)) => Json(json!({"record": record})).into_response(),
        None => (StatusCode::NOT_FOUND, Json(json!({"error": "no such passkey"}))).into_response(),
    }
}

async fn vault_save(State(vault): State<SharedVault>, headers: HeaderMap, Json(asked): Json<Value>) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let record = asked["record"].clone();
    let mut vault = vault.lock().unwrap();
    // The same passkey again (a retry) keeps its id.
    let same = |kept: &Value| kept["rp_id"] == record["rp_id"] && kept["credential_id"] == record["credential_id"];
    if let Some((id, _)) = vault.records.iter().find(|(_, kept)| same(kept)) {
        return Json(json!({"id": id})).into_response();
    }
    let id = format!("pk{}", vault.records.len() + 1);
    println!("passkey vault: saved {id} for {} from token {}", record["rp_id"], asked["token"]);
    vault.records.push((id.clone(), record));
    Json(json!({"id": id})).into_response()
}

async fn vault_keys(State(vault): State<SharedVault>, headers: HeaderMap) -> Response {
    if !authorized(&headers) {
        return unauthorized();
    }
    let vault = vault.lock().unwrap();
    let keys: Vec<&Value> = vault.records.iter().map(|(_, record)| &record["private_key"]).collect();
    Json(json!({"private_keys": keys})).into_response()
}
