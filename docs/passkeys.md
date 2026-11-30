# Passkeys for agents

An agent can sign in to a site with a passkey, or register one there, through a **passkey vault**: a small HTTPS
service you run, which keeps your passkeys and decides which agent may use which. easi.run keeps no passkey. For one
sign-in or one registration, it takes the passkey from your vault, puts it in a virtual authenticator of the page
that shows, and takes it out again: the site sees an ordinary platform authenticator (as Windows Hello or iCloud
Keychain would be) with that passkey in it. A passkey the site registers goes to your vault.

This page is for whoever runs easi.run and writes the vault: the contract your vault implements, how to turn it on,
what the agent's tools do, and the limits.

## How it goes

1. The agent opens the site's sign-in page in its session, and calls `list_passkeys` with the site's relying party
   (`rp_id`, such as `example.com`): easi.run asks your vault which passkeys this agent may use there.
2. It calls `arm_passkey` with one passkey's `id` (or `register: true`): easi.run gets that passkey from your vault,
   checks that the page that shows is the site's (https, on `rp_id` or one of its subdomains), and puts it in that
   page's authenticator alone.
3. The agent clicks the site's own button (*Sign in with a passkey*, *Add a passkey*). The browser signs, the site
   verifies, as it would with a person's device.
4. The agent calls `end_passkey` once the site signed it in. A registration ends by itself once the site made the
   passkey, which easi.run then sends to your vault.

Taking the passkey out does not sign the agent out: the site keeps its session in its cookies. Signing in again
later, or a site that asks for the passkey again before a sensitive action, is another `arm_passkey`.

easi.run asks the browser to take the passkey out at the latest after 60 seconds, as soon as the agent calls
`end_passkey`, when the page leaves the relying party's domain, when a person takes control, and when the session
stops. The browser normally confirms at once. If it does not, the passkey may still be usable in that page: the agent
is told (`passkey_status`'s `error`), the session can no longer change hands (a takeover stops it), and no other
passkey or chat goes in. Stop the session then. A person taking control, a
saved session's save, and the session's end all wait for the browser's word that the passkey is out (its answers to
clearing the authenticator's credentials, removing the authenticator, and taking the page's authenticators away); a
session whose browser never says so is stopped, and no chat starts beside it meanwhile.

## Turning it on

Set these in the `.env` in the checkout (`~/easi.run/.env` for an installation the installer made), then run the
installer again from your home directory (not the checkout), `cd ~ && curl -fsSLO https://easi.run/install.sh && bash
install.sh` (with `--update` when it says a newer
release is out), which keeps your `.env` and recreates the admin with them (a `docker compose restart` keeps the
environment it had). Installed by hand, run `DOCKER_GID=$(stat -c %g /var/run/docker.sock) docker compose up -d` in the
checkout.

| Setting | What it is |
| --- | --- |
| `ADMIN_PASSKEY_VAULT` | Your vault's base URL, `https://` with a host (and a path, if you like; no query or fragment). easi.run POSTs to `{base}/v1/passkeys/list`, `/get` and `/save`. |
| `ADMIN_PASSKEY_VAULT_TOKEN` | The bearer easi.run sends your vault (`Authorization: Bearer …`): printable ASCII, no spaces. |
| `ADMIN_PASSKEY_VAULT_CA` | Optional: a PEM certificate (or several) your vault's certificate is trusted by, instead of the public roots, for a vault with a private CA or a self-signed certificate. A path the admin can read: put the file in its state volume (from the checkout, `cd ~/easi.run && docker compose cp ~/ca.pem admin:/var/lib/admin/passkey-vault-ca.pem`) and set `/var/lib/admin/passkey-vault-ca.pem`. It is read at each request, so it may be replaced while the admin runs. |

Unset, the tools answer that the installation has no passkey vault. Your vault must be reachable from the admin's
container. easi.run does not hide it from the browsers: one on a public address is reachable through a session's
egress like any site, so let only your bearer reach what it keeps (and keep it off the public internet if you can).

## The vault's contract

Three `POST` routes under your base URL, each with a JSON body and a JSON answer (`Content-Type: application/json`),
called with your bearer. easi.run follows no redirect, waits 10 seconds at most, and reads at most 2 MiB of an
answer. Any status other than 2xx is a refusal: put a short reason in `{"error": "..."}`, which the agent is shown
(except for `/save`, whose request holds a private key: its refusal is shown without your words, which might quote
it).

Every request names the agent by `token`: the id of the easi.run agent token it calls with (16 hexadecimal digits,
as the admin's token list shows it), never the token itself. Your vault decides, per token and relying party, what to
list, what to give, and whether to let it register: that is where you customize it.

Binary fields are unpadded base64url. A **record** is a passkey as your vault keeps it:

```json
{
  "rp_id": "example.com",
  "credential_id": "base64url",
  "user_handle": "base64url, 1 to 64 bytes",
  "private_key": "base64url of the P-256 private key, PKCS#8 DER with its public key (as WebCrypto and Chrome export it)",
  "sign_count": 0,
  "backup_eligible": true,
  "backup_state": true,
  "user_name": "alice@example.com",
  "user_display_name": "Alice"
}
```

### `POST {base}/v1/passkeys/list`

```json
{"token": "0123456789abcdef", "rp_id": "example.com"}
```

answered with the passkeys this token may use for this relying party (easi.run shows the agent the first 200), by an `id` of your own (at
most 256 bytes), and whether it may register a new one:

```json
{"credentials": [{"id": "work-alice", "user_name": "alice@example.com"}], "register": false}
```

### `POST {base}/v1/passkeys/get`

```json
{"token": "0123456789abcdef", "rp_id": "example.com", "id": "work-alice"}
```

answered with that passkey's record: `{"record": {...}}`. Refuse (403, 404) one this token may not use.

### `POST {base}/v1/passkeys/save`

```json
{"token": "0123456789abcdef", "record": {...}}
```

after a site registered a passkey through `arm_passkey` with `register: true` (easi.run asks only when `list` said
`register: true`). Keep it, and answer its id: `{"id": "work-alice-2"}`. The same `rp_id` and `credential_id` saved
again (a retry) must answer the same id. easi.run asks once the browser made the passkey, which may be before the site
accepted it: if your vault refuses or does not answer, the agent is told, and the site may hold a passkey nobody keeps
(remove it in the site's account settings); if the site then refuses it (the page says so), your vault keeps a passkey
the site does not know (delete it).

### A starting point

[`examples/passkey-vault/vault.py`](../examples/passkey-vault/vault.py) is a complete vault in one Python file (the
standard library only): passkeys in a JSON file, a per-token policy you edit, HTTPS with your certificate. Read it,
then make it yours: keep the keys where your secrets live (a secrets manager, an HSM-backed store you export from),
and log who used what.

## What the agent sees

The tools take the session (the agent API: `POST /api/agent/sessions/{id}/tools/{tool}`; MCP: `session` and
`arguments`):

| Tool | Arguments | Answer |
| --- | --- | --- |
| `list_passkeys` | `rp_id` | `{rp_id, credentials: [{id, user_name}], register}` |
| `arm_passkey` | `rp_id`, and `id` or `register: true` | `{armed: true, rp_id, mode, origin, expires_in_seconds}` (`origin`: the page's, never its whole address), or an error that says why the passkey did not go in |
| `passkey_status` | none | `{state}`: `arming`, `armed`, `ending`, `saving` (the vault keeps a registration), or `ended` with `outcome` (`stopped`, `registered`, `left`, `gone`, `failed`...), `signed` (whether the browser signed with it), `saved_id` for a registration the vault kept, and `error` |
| `end_passkey` | none | as `passkey_status`, once the passkey is out |

The agent never sees a private key, nor a credential id. The session's timeline records each call with the relying
party it named.

## Where a passkey may go

- Only a session the calling token started (revoking the token stops it, and the passkey with it), and only an
  agent token: not the local MCP socket, not a session's chat. Not a session resumed from a saved session, nor one
  with a chat beside it: other tokens the saved session allows, or the chat, could drive the page while the passkey is
  in (no chat starts while one is in). The administrator, who configures the vault, can still drive any session.
- Never a session with Developer tools: a debugger there could read the key.
- Never the public demo.
- Never while a person holds control, and one operation per session at a time. While the passkey is in (until
  the browser confirms it is out, which easi.run asks for after 60 seconds at most), the site may ask it to sign more
  than once: a sign-in is not limited to one signature, only to that time.
- Only into the page that shows, and only when it is the relying party's: https, on `rp_id` or a subdomain of it.
  The browser also applies WebAuthn's own rules to each ceremony (a frame of another site cannot use the passkey
  unless the site's own rules let it).

## The counter

A passkey whose record says `sign_count` 0 (or -1) goes in without a counter, as synced passkeys (iCloud Keychain,
Google Password Manager, Bitwarden, 1Password) already are: the site sees 0, and the person's own devices keep using
the same passkey beside easi.run.

A passkey with a counter (each one a site registered through easi.run starts at 1) starts past the highest counter
easi.run gave it, kept in `passkey-counters.json` in the admin's state volume, past its record's `sign_count`, and
past a floor that grows with the clock (four a second), which makes it unlikely that a lost state volume gives a site
a counter it saw before. easi.run
reserves a range of 1,000 on disk before the passkey goes in, takes the passkey out once it signed that many times, and
gives back what was not used once the browser said it is out: a crash of the admin then does not give a counter
twice, unless the site had the passkey sign more than 1,000 times in its 60 seconds (the browser signs before it
tells easi.run). Your vault does not need to update `sign_count`. Use a counted
passkey from one easi.run installation, one session at a time (easi.run refuses a second session meanwhile): two
installations would each give its counter, and a site that checks counters would take the passkey for a clone.

A passkey whose site stored a counter above 0 from another authenticator, but whose record says 0, would go in
without one and look cloned to a site that checks: give such a passkey its real `sign_count`.

## Limits

- **ES256 passkeys only** (P-256), discoverable ones (the site does not need your user name to find them): what
  passkeys almost always are. If a site registers another kind (one it asks not to be discoverable, or of another
  algorithm), the browser may still make it and the site may accept it, but easi.run does not give it to your vault:
  the registration ends without `saved_id` (as `expired`, or with an `error`), and the site holds a passkey nobody
  keeps (remove it in the site's account settings).
- **Sites that require attestation** from a particular authenticator (some banks, some corporate sign-ins) refuse
  the browser's virtual authenticator.
- **The passkey in the address bar**: some sites offer the passkey as you open the page (conditional mediation),
  before the agent armed one. Click the site's passkey button after `arm_passkey` instead; a popup sign-in may need
  its button clicked again once the popup shows.
- **Passkeys that cannot leave their device** (a security key, a phone's passkey) cannot be used: your vault must hold
  the private key.

## Security

The private key passes through the admin's memory, the display's, and the browser's while the passkey is in. A page
that took over the browser at that moment could read it: use passkeys of accounts you give the agent anyway, and keep
the vault's bearer as you keep any secret. easi.run never writes a key to disk, to a log, to a tool's answer, to the
timeline, or to a replay. The admin overwrites the copies it keeps once done with them; its HTTP and JSON libraries'
buffers, and the display's and the browser's copies, are freed without being overwritten. The browser's virtual authenticator signs without asking anyone: whoever controls
the session while the passkey is in can use it, which is why easi.run asks the browser to take it out after one
sign-in or registration (60 seconds at most), and has it out before a person takes control.
