#!/usr/bin/env python3
"""A passkey vault for easi.run, as docs/passkeys.md describes one: a starting point to make your own.

Standard library only. Passkeys live in a JSON file (mode 0600); who may use what is POLICY below. It serves HTTPS
with your certificate and key, and takes one bearer (the one easi.run's ADMIN_PASSKEY_VAULT_TOKEN sends):

    VAULT_TOKEN=... python3 vault.py --cert cert.pem --key key.pem --store passkeys.json --port 8443

then set ADMIN_PASSKEY_VAULT=https://<this host>:8443 (and ADMIN_PASSKEY_VAULT_CA to cert.pem when it is
self-signed). Keep the store where your secrets live: it holds private keys.
"""

import argparse
import hmac
import json
import os
import secrets
import ssl
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

# Who may do what: per easi.run token id (16 hex digits, as the admin's token list shows it), the relying parties it
# may sign in to, and those it may register a new passkey with. "*" is every token. Edit it.
POLICY = {
    "*": {"sign_in": [], "register": []},
    # "0123456789abcdef": {"sign_in": ["example.com"], "register": ["example.com"]},
}

MAX_BODY = 64 * 1024
LOCK = threading.Lock()


def allowed(token, rp_id, what):
    rules = POLICY.get(token) or POLICY.get("*") or {}
    return rp_id in rules.get(what, [])


def load(path):
    try:
        with open(path, encoding="utf-8") as f:
            return json.load(f)
    except FileNotFoundError:
        return {"passkeys": []}


def store(path, data):
    temp = path + ".tmp"
    fd = os.open(temp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump(data, f, indent=2)
        f.flush()
        os.fsync(f.fileno())
    os.replace(temp, path)
    # The rename itself survives a power loss only once its directory is synced: a site already holds the passkey.
    directory = os.open(os.path.dirname(os.path.abspath(path)), os.O_RDONLY)
    try:
        os.fsync(directory)
    finally:
        os.close(directory)


class TLSServer(ThreadingHTTPServer):
    """Each connection's TLS handshake runs in its own thread, with a timeout, so a client that stalls in it holds
    up nobody else."""

    context = None

    def get_request(self):
        sock, address = self.socket.accept()
        sock.settimeout(10)
        return self.context.wrap_socket(sock, server_side=True, do_handshake_on_connect=False), address


class Vault(BaseHTTPRequestHandler):
    server_version = "passkey-vault"

    def answer(self, status, body):
        data = json.dumps(body, ensure_ascii=False).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(data)

    def log_message(self, fmt, *args):
        # Never the bodies: they hold private keys.
        sys.stderr.write("%s %s\n" % (self.address_string(), fmt % args))

    def do_POST(self):
        expected = "Bearer " + self.server.token
        if not hmac.compare_digest(self.headers.get("Authorization", ""), expected):
            return self.answer(401, {"error": "bad bearer"})
        length = int(self.headers.get("Content-Length") or 0)
        if length > MAX_BODY:
            return self.answer(413, {"error": "too long"})
        try:
            asked = json.loads(self.rfile.read(length) or b"{}")
        except ValueError:
            return self.answer(400, {"error": "not JSON"})
        token = str(asked.get("token", ""))
        route = self.path
        with LOCK:
            data = load(self.server.store)
            if route == "/v1/passkeys/list":
                rp_id = str(asked.get("rp_id", ""))
                listed = [
                    {"id": p["id"], "user_name": p["record"].get("user_name")}
                    for p in data["passkeys"]
                    if p["record"]["rp_id"] == rp_id and allowed(token, rp_id, "sign_in")
                ][:1000]
                return self.answer(200, {"credentials": listed, "register": allowed(token, rp_id, "register")})
            if route == "/v1/passkeys/get":
                rp_id, wanted = str(asked.get("rp_id", "")), asked.get("id")
                if not allowed(token, rp_id, "sign_in"):
                    return self.answer(403, {"error": "not for this token"})
                for p in data["passkeys"]:
                    if p["id"] == wanted and p["record"]["rp_id"] == rp_id:
                        return self.answer(200, {"record": p["record"]})
                return self.answer(404, {"error": "no such passkey"})
            if route == "/v1/passkeys/save":
                record = asked.get("record") or {}
                rp_id = str(record.get("rp_id", ""))
                if not allowed(token, rp_id, "register"):
                    return self.answer(403, {"error": "this token may not register here"})
                for p in data["passkeys"]:
                    same = p["record"]["rp_id"] == rp_id and p["record"]["credential_id"] == record.get("credential_id")
                    if same:
                        return self.answer(200, {"id": p["id"]})
                new_id = "pk-" + secrets.token_hex(6)
                data["passkeys"].append({"id": new_id, "record": record, "saved_by": token})
                store(self.server.store, data)
                return self.answer(200, {"id": new_id})
        return self.answer(404, {"error": "no such route"})


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--cert", required=True)
    parser.add_argument("--key", required=True)
    parser.add_argument("--store", default="passkeys.json")
    parser.add_argument("--host", default="0.0.0.0")
    parser.add_argument("--port", type=int, default=8443)
    args = parser.parse_args()
    token = os.environ.get("VAULT_TOKEN", "")
    if len(token) < 16:
        sys.exit("set VAULT_TOKEN to a long random secret: the bearer easi.run calls with")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.minimum_version = ssl.TLSVersion.TLSv1_2
    context.load_cert_chain(args.cert, args.key)
    server = TLSServer((args.host, args.port), Vault)
    server.context, server.token, server.store = context, token, args.store
    print(f"passkey vault on https://{args.host}:{args.port}, keeping {args.store}")
    server.serve_forever()


if __name__ == "__main__":
    main()
