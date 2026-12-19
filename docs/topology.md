# Topology

[`design.md`](design.md) states the requirements; this page fixes the concrete identities, mounts, and templates the
implementation uses, including the per-session DevTools choice explained in [`agent-compatibility.md`](agent-compatibility.md).

## Identities

| uid | Who | Groups (each session container's primary group is its uid; the rest are supplementary) |
|---|---|---|
| 10001 (A) | Chrome and its D-Bus session and accessibility buses (`browser`); the agent in DevTools mode | `10011` wayland, `10012` bus, `10016` proxy clients (browser only) |
| 10002 (B) | the compositor (`display`) | `10011` wayland, `10013` agent-sockets, `10014` streams |
| 10003 (C) | the egress proxy (`proxy`) | `10016` proxy clients |
| 10004 (D) | the admin web application (`admin`) | `10014` streams (its primary group), `10015` controller |
| 10005 (E) | the Cua Driver in the default mode (`agent`) | `10012` bus, `10013` agent-sockets |
| 10006 (F) | the controller (`controller`), the only Docker-socket holder | `10015` controller (its primary group), the host's docker group |
| 10007 (G) | a chat's program (`runner`) | `10014` streams, `10016` proxy clients |
| 10008 (H) | a session's CDP relay (`cdp`), in a session started with CDP | `10017` cdp |

In DevTools mode the agent runs as 10001:10001 with supplementary `10012` and `10013`; Chrome never holds `10013`. In a
session started with CDP the browser also holds `10017`, for its CDP socket.

## Long-lived services (`compose.yaml`)

The limits below are `compose.yaml`'s; the public demo's Compose file (`demo/compose.yaml`) sets its own.

- `admin` (D): on the `admin` network; publishes HTTPS on `127.0.0.1:${ADMIN_PORT:-9443}`, and the direct path's UDP
  port at `${ADMIN_PORT:-9443}/udp`, on loopback unless `ADMIN_UDP_BIND` is `0.0.0.0` (as install.sh sets it with
  `ADMIN_UDP_URL`, without which the admin does not answer there); mounts the `admin-state` volume at
  `/var/lib/admin`, the `streams` volume at `/run/streams` and the `controller` volume at `/run/controller`; 1 CPU,
  256 MiB and no swap, 512 processes. No Docker access.
- `controller` (F): no network (`network_mode: none`); the Docker socket; serves `/run/controller/controller.sock`;
  0.5 CPU, 128 MiB and no swap, 128 processes.
- Volumes: `admin-state` (the password hash, the agent tokens' hashes, the saved sessions' key salt `key-salt`,
  their list with each one's wrapped key `profiles.json`, and their sealed archives under `profiles/`, the egresses
  `egresses.json` (mode 0600, their credentials included), the TLS certificate and key, and the local MCP socket
  `mcp.sock` unless
  `ADMIN_LOCAL_MCP` is 0), `streams` (a
  tmpfs created `2770 10004:10014` by its volume options, so new directories keep the group), `controller`
  (`0770 10006:10015`).

## Per-session resources (created by the controller from fixed templates)

Every resource carries the labels `run.easi.instance=<instance>`, `run.easi.session=<id>` and `run.easi.role=<role>`;
names start with `<instance>-<id>-` (`CONTROLLER_INSTANCE`, default `easirun`). A session id is 12 lowercase hex characters.
Cleanup only ever matches its own instance, so installations (an installed one, the bench stack and the public demo)
can share one Docker Engine without touching each other's sessions.

Networks:
- `<instance>-<id>-egress`: a bridge with outbound access, IPv6 off, its host interface named `er-<id>` (the host rule
  in [`security.md`](security.md#boundaries) drops what it sends the host); in the walled garden
  (`CONTROLLER_BENCH_FIXTURE_ONLY=1`) it is internal, with no route off the host. Only `proxy`.
- The browser deliberately joins **no** network (`network_mode: none`): on any Docker network the engine places its
  embedded DNS resolver (a UDP and a TCP socket on 127.0.0.11) in the container, so the browser would hold a UDP socket
  and a resolver it could query; with no network its namespace has only loopback, and there is no gateway, no DNS, and
  no UDP at all. Chrome's proxy is `http://127.0.0.1:3128`, the browser launcher's forwarder, which carries each
  connection unchanged to the proxy's Unix socket, which accepts only uid 10001.
  The launcher then runs itself and Chrome in their own user namespace (only uid and gid 10001, unchanged) and network
  namespace, whose links are loopback and a veth pair `eth0`/`eth1` with `192.168.1.100/24` on `eth0`, no IPv6 address
  but loopback's, and no route beyond that subnet: Chrome sees an online link (otherwise it reads offline,
  `navigator.onLine` false), and no connection leaves that namespace but through the forwarder (what listens in it is
  the forwarder and, in DevTools mode, Chrome's own DevTools, both on loopback). The buses start before,
  in the container's namespace, so their peers' uids stay what they are. In DevTools mode the launcher first binds
  `127.0.0.1:9222` in the container's namespace, which the agent shares, and carries each connection to Chrome's
  DevTools at the same port in Chrome's; Chrome inherits that listener (descriptor 5) and never accepts on it.

Volumes (local driver, `type=tmpfs`, `noexec,nosuid,nodev`):
- `<instance>-<id>-wayland`: `uid=10002,gid=10011,mode=0750`. The browser's Wayland socket and the sound FIFO `audio`
  (`0660`). `display` rw; `browser` ro (it can connect and write samples but never create, replace, or remove).
- `<instance>-<id>-agent`: `uid=10002,gid=10013,mode=0750`. The privileged Wayland socket and `cua-inject`. `display` rw;
  `agent` ro.
- `<instance>-<id>-bus`: `uid=10001,gid=10012,mode=0750`. The session and accessibility bus sockets. `browser` rw; `agent` ro.
- `<instance>-<id>-proxy`: `uid=10003,gid=10016,mode=0750`. The proxy's socket. `proxy` rw; `browser` ro.
- `<instance>-<id>-cdp`, in a session started with CDP: `uid=10001,gid=10017,mode=0750`. The CDP socket, which the
  browser's launcher serves (`0660`, its group `10017`, which only the relay and the browser hold) and forwards to
  Chrome's DevTools on its loopback. `browser` rw (at `/run/browser/cdp`); `cdp` ro.
- The stream socket lives in the `streams` volume, mounted into `display` with `subpath=<id>` (a directory the admin
  creates `0770 10004:10014` before asking for the session), so a display sees only its own directory.

Containers (all: read-only root, `cap_drop: ALL`, `no-new-privileges`, no devices, each image an immutable id: given
as `<repository>@sha256:<digest>`, or a local tag the controller resolves to its image id once at start; Docker's
`init` as the first process of each one but `agent`, which runs in the browser's PID namespace):
- `display` (B): `network_mode: none`; 2 CPUs (1 in a benchmark lane), 512 MiB (a recording encodes beside the live stream); 256 processes; `nofile` 32768; `/tmp` tmpfs.
- `proxy` (C): `<instance>-<id>-egress`, and in the bench and demo profiles the fixture network
  (`CONTROLLER_BENCH_NETWORK`) too; listens on its Unix socket; 0.5 CPU, 128 MiB, 256 processes. With an egress, its standard
  input is open (`PROXY_UPSTREAM_STDIN=1`) until the controller writes the upstream there once; it then resolves names
  by DNS over HTTPS and connects through that upstream only.
- `browser` (A): no network; 2 CPUs and 2 GiB by `compose.yaml`'s defaults (`BROWSER_CPUS`, `BROWSER_MEMORY_MIB`;
  `install.sh` gives each browser what the server's memory leaves a session, from 2 to 8 GiB, unless `.env` sets it;
  `compose.bench.yaml` gives it 1 CPU, the demo 1 CPU and 1 GiB); 2048 processes; the browser
  seccomp profile; tmpfs `/tmp`, `/home/browser` (16 GiB, so pages see an ordinary storage quota; the memory limit
  bounds it), `/downloads`, and `/uploads` (1 GiB) with `noexec`; `--shm-size`
  512 MiB. PulseAudio runs as the same uid, its socket in `/home/browser/pulse`; the launcher serves the file chooser
  portal on the session bus and holds the browser socket's files global. With `BROWSER_PROFILE=1` the launcher waits
  for the saved session's profile `profile-restore` puts in place at `/home/browser/profile` before it starts Chrome. Chrome is
  started as an ordinary maximized window at the screen's size (a profile seeded with that placement and the system
  title bar, so the compositor's empty server-side decorations replace Chrome's shadows), with its sandbox, the managed
  policy, `--proxy-server=http://127.0.0.1:3128`,
  `--proxy-bypass-list=<-loopback>`, `--password-store=basic`, the launcher's `--remote-debugging-pipe`, and, only in DevTools mode, `--remote-debugging-port=9222` (loopback).
- `cdp` (H), in a session started with CDP only (DevTools mode, never in the walled garden): the proxy image in its
  relay mode (`PROXY_RELAY_LISTEN=0.0.0.0:9222`, `PROXY_RELAY_SOCKET=/run/cdp/cdp.sock`, nothing else), on its own
  network `<instance>-<id>-cdp` (a bridge, never internal, since Docker publishes no port of an internal one; its host
  interface `ec-<id>`, outside the `er-+` rule, which would drop its replies to the host), its one port `9222/tcp`
  published on `127.0.0.1` alone at the first free port of `9222-9237`, which the creation's answer gives
  (`cdp_port`); `<instance>-<id>-cdp` mounted read-only at `/run/cdp`; 0.25 CPU, 64 MiB and no swap, 64 processes;
  `net.ipv4.ip_forward=0`. It carries each connection unchanged to the browser's socket, whose path is fixed, so no
  client chooses where it goes. `profile_save` removes it before the profile is packed.
- `agent` (E, or A in DevTools mode): `pid: container:<browser>`; `network_mode: none` (default) or
  `container:<browser>` (DevTools mode); 0.5 CPU, 512 MiB, 512 processes; tmpfs `/tmp`. Its command, the execute-only (so
  non-dumpable) `agent-idle`, idles; the controller's only exec in it is `/usr/local/bin/agent-mcp` (which executes the
  execute-only `cua-driver mcp`, so the driver is non-dumpable).

A session's chat (`chat_start`, never part of creating the session; see `admin/src/chat.rs`) adds, with the same hardening
and labels as the session's, so that its stop or a cleanup removes them too:
- `<instance>-<id>-runner-proxy` (C) and its volume, as `proxy` is, but with no upstream ever and the runner as its one
  client (`PROXY_CLIENT_UID=10007`): the session's own network, the default public-address and port rules (never the
  private network allowlist), 0.5 CPU, 128 MiB, 256 processes.
- `<instance>-<id>-runner` (G): no network; 2 CPUs, 2 GiB by `compose.yaml`'s default (`CHAT_MEMORY_MIB`), no swap, 512
  processes; `/tmp` tmpfs (256 MiB, `noexec`);
  `/home/runner`, read-write, the account's home; the session's folder, a volume of its own
  (`<instance>-folder-<place>`) that every account's chat in the place mounts read-write, at `/home/runner/work/<place>`
  (over the home's own directory of that name: the path a program keeps its conversations by) and at `/run/chat/work`
  (where the image has an empty directory of the runner's own, which a new folder takes its ownership from); the home
  once more at `/run/chat/home`, without the folder over the place, for `runner-settle`; the keep of the place's
  conversations, a volume as the folder (`<instance>-chats-<place>`), at `/run/chat/chats`: beside the folder and not
  in it, so that whatever empties the folder leaves them, with a link to it in the folder (`.chats`); `/run/chat/proxy` read-only, that proxy's socket; `/run/chat/mcp`
  read-only, the `streams` volume at `subpath=chat-<id>`, a directory the admin makes `0750 10004:10014` with the MCP
  socket and the file socket it serves for this chat (`0660`, only uid 10007 answered), and in `pictures/` the pictures pasted into its
  terminal (`0640`, the latest 32 within 8 MiB for every chat's). Its command, `runner-start`,
  forwards `127.0.0.1:3128` to the proxy's socket and `127.0.0.1:3129` to the file socket, and keeps one program running on a `tmux` terminal, as the vendor's installer put
  it in the home, in `work/<place>` there (`RUNNER_PLACE`: the saved session's id, or else the session's), where it opens the
  conversation it last had; one the memory limit ends opens it again. Before it starts, `runner-settle` brings what the
  account has of the place to where every account's chat finds it, once: its files from before sessions had a folder
  into the folder (over nothing: a name the folder has goes under `from-<program>`), and its conversations into the
  keep, `<program>-<account>` there, each whole or not at all, with a link where the program looks for it (Claude
  Code's directory for the folder's path, with what it noted; each Codex conversation that says it was had in the
  folder; Antigravity's and Muse Code's stay in the home, in their own keeping, where each finds them by the folder's path). So a
  conversation is there once, written by its program where every account's reads it. A Codex
  conversation begun while the chat runs is a file of the home until its program ends or the place is next settled,
  and `runner-history` copies it to the keep meanwhile. As the place is settled before a chat starts, the pictures
  a tool showed Claude Code are taken out of its conversations there (`runner-lean`), a line of text in each one's
  place and the rest of each line as it was: it writes every screenshot an agent was shown into the conversation,
  twice, keeps a file of it beside, and never takes any of it out. What goes is an image block in the list of what a
  tool's result holds, in both copies a line has of that list, and then the file the list names for it; what a
  person pasted or attached stays, as does a picture kept any other way (the terminal's copy of an image file the
  agent read, a picture a tool answered only as a file). A conversation is looked at from where it was last found
  clean, and only one that gained a picture is read whole and written again; the cleaned one takes its place by its
  name in one step, and never while the account's program runs in the place (a chat holds
  `.easi-open-claude-<account>` in the keep for as long as it does, and does not start without it). The
  conversations of an account that was removed are not cleaned: only a home's settling cleans them.
  Codex's conversations stay whole: Codex follows a conversation's file by how far into it it has read, under the
  conversation's id, so a file that became shorter is one it no longer follows, and a cleaned copy under a new id
  would be a new conversation to it, without what it keeps beside the old one by id. The program is told of
  `EASI_SCRATCH`, `.easi-scratch` in the folder (made as the chat starts, and never a link), for large disposable work,
  which the folder's count then takes in; its own temporary files stay where it puts them (`TMPDIR` is not changed).
  `/usr/local/bin/easi-space` says where what the session and the account keep is and how big, reading only: the
  folder, each kept conversation, the account's home without the folder, and the disk. The keep's README says to leave
  the conversations as they are; one in an earlier release's words is replaced by the current one as the place is
  settled, never one anyone else wrote. The controller's execs there are the terminal (`runner-attach`) and
  `runner-usage`, which counts what the folder and the keep take on disk (`total`) and, at the same time, what the
  account's home takes without the folder (`account`, `/run/chat/home`), each within 10 seconds or not at all.
- `<instance>-<id>-settle`, before the runner and only when other accounts have homes: the runner image with
  `RUNNER_SETTLE=1`, no network, 1 CPU, 512 MiB, 128 processes, the folder, the keep, and each other account's home
  at `/run/chat/others/<account>`. It runs `runner-settle` for each, so that what the others did in the place before
  is there whichever account opens first, and exits; the chat's start waits ten seconds for it, and a move of
  gigabytes goes on beside the chat and ends with it, to go on at the next start. As a home, a folder and a keep
  carry no session's label: no session's stop and no cleanup takes them, and only the uninstall removes them. The image (`runner/`) holds no program of any vendor, and easi.run publishes none: `install.sh` builds it
  on the server from Debian's own packages, since they include programs under the GPL.
- An account's home, `<instance>-account-<account>`: an ordinary local volume labelled with the instance and the account and
  with no session's label, so it outlives sessions and cleanups. Every open chat of the account mounts it, as terminals on one
  machine share a home; `account_remove`, refused while one is open, and the uninstall remove it.

## Controller operations (closed set)

`create_session`, `stop_session`, `inspect_session`, `agent_attach` (start the one MCP exec and relay its stdio),
`agent_terminate` (kill the agent container and prove it exited), `agent_restart`, `profile_restore` and
`profile_save` (start the launcher's `/usr/local/bin/browser-launch profile-restore` or `profile-save` in the browser
container, as 10001:10001, and relay its standard streams: a restore only in a session created with `profile`, whose
browser gets `BROWSER_PROFILE=1`; a save in any session but a walled one, as the admin keeps the sessions that run when
it stops; see [`security.md`](security.md#boundaries)), `chat_start`, `chat_stop`, `chat_attach` (the one exec with a terminal: `runner-attach`, as 10007, relayed), `chat_resize`,
`chat_usage` (`runner-usage`), `chat_say`, `chat_send` and `chat_receive` (`runner-say`, `runner-send`, `runner-receive`, as
10007, their standard streams relayed: a message or a file between two chats that collaborate), `account_remove`, `check_egress` (check one upstream, as below),
`cleanup` (remove every labelled orphan and report it). Every exec is one of these commands with its user, standard streams, no terminal but a chat's, no privileges, no
environment or working directory, checked again right before it is created. Anything else is refused and logged.

## Egress checks (`check_egress`)

Each check gets a fresh id, outside every session's and other check's, and, labelled with it as a session's resources
are (`run.easi.role=check`):
- `<instance>-<id>-egress`: a network made as a session's (its host interface `er-<id>`, so the host rule holds; never
  internal, as the walled garden, which has no egress, refuses checks).
- `<instance>-<id>-check` (C): the proxy image, `PROXY_CHECK=1` and nothing else in its environment, on that network
  and, in the bench profile, the fixture network, as a session's proxy; no volume, no supplementary group, no listener;
  read-only root, `cap_drop: ALL`, `no-new-privileges`, init, `net.ipv4.ip_forward=0`; 0.25 CPU, 64 MiB and no swap,
  64 processes. Its standard input takes the upstream once; its standard output gives one line of outcome, which the
  controller holds to its shape.

Both are removed by their label once the container answered, or 30 seconds after it started, whatever the outcome. At
most four checks run at once; a check whose removal failed counts among them until a cleanup, and one whose creation
Docker never answered until the controller restarts, since it may still take effect. The controller removes an earlier
run's checks at its start. Checks do not count toward `CONTROLLER_MAX_SESSIONS`.
