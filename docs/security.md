# Security model

What easi.run protects, from whom, what holds each boundary, and which test proves it. The requirements are in
[design §4](design.md#4-security-requirements); the exact uids, mounts, and limits are in [`topology.md`](topology.md).
To report a vulnerability, see [`SECURITY.md`](../SECURITY.md).

## Assets

- The person's control of the browser, and whatever they type or paste.
- The logins, site data, history and preferences their persistent sessions keep.
- The host and its Docker engine.
- Other browser sessions on the same installation.
- The agent's integrity and its view of the page.

## Adversaries

1. A malicious page, up to a compromised Chrome renderer or browser process, running as uid A.
2. A hostile Wayland client on either compositor socket.
3. A malicious or modified viewer: someone with the admin password but without the lease, or a lease holder with a
   modified client (in the public demo, any visitor), including the camera pictures and microphone packets it sends a
   recording.
4. A network attacker between the person and the admin application.
5. Another local user of the host.

## Boundaries

**Browser to everything else.** Chrome keeps its own sandbox, under the browser seccomp profile (Docker's default
plus the namespace calls the sandbox needs, without the 32-bit x86 ABI or `socketcall`, through which a socket's
address family would escape the profile's check; `tests/tests/seccomp.rs`, such as
`seccomp::no_call_or_abi_reaches_sockets_around_the_rules`). Its container has no capability, no device, a read-only
root, no shell, and **no network at all** (`security::socket_inventories_show_only_the_intended_endpoints`,
`security::the_browser_reaches_nothing_but_the_proxy`). Its only egress is a loopback forwarder to the proxy's Unix
socket, and the proxy accepts only uid A on that socket (`proxy::tests::the_unix_listener_serves_only_its_client_uid`).
Chrome and the forwarder run in a user and network namespace of the launcher's whose only interfaces are its loopback
and a veth pair reaching nothing but itself, so Chrome reads online; that namespace maps only uid and gid A and the
launcher drops every capability in it before Chrome starts (`browser/launch/src/netns.rs`). In DevTools mode too: the
endpoint the agent reaches stays in the browser container's own namespace (see Agent, below).
The profile, downloads and uploads live in the browser container's tmpfs, inside its memory limit, which leaves it no
swap, and go with the session; a persistent session also saves its profile, encrypted, when it is stopped (see
**Persistent sessions** below). Every session container, the admin, the controller and `init` run with a core limit
of 1, soft and hard, which the kernel takes as no core dump at all: it writes no core file, and pipes nothing to a
collector the host's core pattern names, so no crashed process's memory (a page's cookies, what the person typed)
reaches the host's disk (`security::containers_run_unprivileged_with_distinct_identities` checks it for the session
containers, the admin and the controller; `compose.yaml` sets it for `init` too). easi.run's own programs (the admin,
the controller, the proxy, the agent's idle process, and the browser launcher before it starts Chrome) are also
non-dumpable.
Pages see an ordinary storage quota while each site stores a bounded amount: the profile's tmpfs is 16 GiB, Chrome
holds each site to 192 MiB, and the browser's memory limit bounds what all sites store together
(`security::a_site_sees_an_ordinary_quota_but_stores_only_a_bounded_amount` checks a quota of at least 10 GiB and a
site stopped between 64 and 256 MiB). The proxy resolves names itself and
connects to the address it resolved, so DNS rebinding cannot redirect it. By default it refuses private, loopback,
link-local, and other special addresses on every resolution, and it connects only to port 443: it accepts only
`CONNECT` and refuses any request to forward plain HTTP (the private network allowlist below is the one exception). Chrome tries every `http://` address over HTTPS first (`HttpsOnlyMode`), so a site
without HTTPS does not open, but one the allowlist admits, which Chrome may first warn about. Chrome's own plain HTTP fetches are refused too, unless the allowlist admits their destination: its clock check, and a certificate's
missing intermediate from its AIA address, so a site whose chain needs that intermediate fails certificate validation
when the proxy refuses its AIA request.

**Private network allowlist, a setting.** Only the administrator widens that, with `PRIVATE_NETWORK_ALLOW` in the
installation's `.env` (empty by default: nothing changes), which the controller checks at start (a rule it refuses stops
it; the walled garden refuses any) and gives the proxy of every session that leaves directly
(`egress::destination::Allow`): never one through an egress, whose upstream dials from outside the host rule below.
The session networks are IPv4 only, so each rule names an IPv4 target and its ports: an address or network, a name, or
every name under one (`*.internal.example`, not that name itself), such as `192.168.1.0/24:80,443 nas.lan:5001`; a
native IPv6 rule is refused (an IPv4-mapped one in brackets, such as `[::ffff:192.168.7.0/120]:80`, is its IPv4
network). A rule admits public addresses and private ones (RFC 1918, shared address space) on its ports;
loopback, link-local (and so cloud metadata at 169.254.169.254), multicast and the other special addresses stay
refused whatever a rule names, as do Alibaba Cloud's metadata service (100.100.100.200, in the shared address space)
and Azure's WireServer (168.63.129.16, a public address, refused even without a rule), and the host's own addresses
stay behind the host rule below. A name is admitted by what the proxy itself resolves it to
for each request, every answer checked and the checked address dialed, so DNS rebinding cannot carry a request past that
check; but a name rule admits whatever private or public address its name resolves to at that moment, so it trusts the
DNS that answers for it. To those
destinations alone the proxy also forwards plain HTTP (`GET http://host/...`, in origin form, with `Connection: close`
and without the proxy's own or hop-by-hop headers), one request and its response to a connection: hyper reads and
frames the request as an HTTP/1 server (a length it cannot tell is refused; a client that waits for `100 Continue`
gets it) and sends it as an HTTP/1 client on the vetted connection, the response's head saying the connection closes,
so a byte reaches the origin only as part of that request and no second request reaches it unchecked
(`proxy/src/plain.rs`); everywhere else the proxy refuses plain HTTP as before. Chrome still tries such an address
over HTTPS first: when that fails (a rule without 443, say), it warns that the connection is not secure, and opens the
site in plain HTTP once the person or the agent chooses to go on
(`security::an_allowlisted_private_site_opens_in_plain_http_past_chrome_s_warning`).
Every rule widens what sessions, the sites they open and their agents reach: name only what they need. Each session's
proxy keeps the rules it started with: a change applies once the installer runs again (`bash install.sh`), which
restarts the admin and the controller, so the sessions running then stop, and those the admin keeps across a restart
(see Resume) come back under the new rules, as every session after does.

**Host services, a setup step.** One host rule keeps sessions off the services on every address assigned to the host
itself, the ports Docker publishes on them included: `iptables -t raw -I PREROUTING 1 -i er-+ -m addrtype --dst-type
LOCAL -j DROP`. Every session's egress bridge's interface is named `er-<session>`, and the rule, first in the raw table's
`PREROUTING`, drops whatever one of them sends such an address before Docker's port redirects (the session networks
are IPv4 only). A CDP relay's bridge alone is named `ec-<session>`, outside the rule, which would drop its replies to
the port Docker publishes for it; it dials nothing (see **CDP** below). `install.sh` puts it first in a `docker.service` drop-in, before every start of Docker (Docker
appends its own rules after it), or the operator adds it by hand ([Quick start](https://docs.easi.run/#/quick-start))
and saves it in the host's firewall configuration. Docker's DNS resolver lives in each container's own namespace and is unaffected.

**Egress through an upstream.** The administrator adds upstream proxies (egresses) in the dashboard, and the person
picks one per session; the browser then says it is where that egress leaves (its time zone and languages), and
Chrome's own location service places it by the upstream's address. Only the administrator manages them: every
`/api/egresses` route takes the password login, and a change the exact origin and the CSRF token too, and is refused in
the demo and to agent tokens, which may only start a session through an egress by its name. The admin keeps them in
`egresses.json` in its state volume (mode 0600, replaced atomically, read only as a regular file of its own, never
through a link), credentials included, so a backup of that volume holds them; no answer, log line or error holds a
credential or the URL it came in, the listing showing only whether an egress has a user name and a password, and its
answers are not cached (`admin/src/egresses.rs`). An upstream may be any address the session networks reach, the
host's own excepted (the host rule above), so whoever holds the password decides where sessions' traffic goes, as the
operator did before.

An egress is saved, or given a new proxy, only once a check passed, and a session starts through it only once a check
of the very upstream it will use passed, just before (or, for an upstream the same for every session, within the last
30 seconds), before any of the session's containers exists; a failed check says why (unreachable, timeout, auth,
refused, tls, protocol, unexpected). The controller runs the check as one more closed operation, `check_egress`, from
where a session's proxy would reach the upstream: a network made as a session's (its `er-` interface, so the host
rule holds) and one container from a fixed, guarded template, the proxy image in its check mode, with no volume,
listener or supplementary group, 0.25 CPU, 64 MiB and 64 processes, given the upstream on standard input. It reaches
the upstream as a session's proxy does, opens a tunnel through it to the DNS-over-HTTPS resolver, resolves
`speed.cloudflare.com` through it, and fetches the metadata Cloudflare's speed test reads
(`https://speed.cloudflare.com/meta`, its certificate verified) through it, which confirms the upstream works and says
the address its traffic leaves from, that address's country and, when known, its region and city; the country suggests
the time zone and languages, and a region or city is kept only as a short place name. Its answer is held to a fixed shape, and
its container and network are removed whatever the outcome; at most four checks run at once, what one could not remove
(or may still make, when Docker never answered its creation) counting among them (`proxy/src/check.rs`, `controller/src/ops.rs`). A check passes for that moment
only: an upstream may fail later, which the session then handles as below.

The session's proxy receives its upstream on standard input from the controller, never in its environment (which
`docker inspect` shows); the session is created only once the proxy accepted it, and a proxy without a valid one
exits. Every connection then goes through the upstream and none directly, even when the upstream fails; the names
pages ask for resolve through it too, by DNS over HTTPS to 1.1.1.1 (its certificate verified), so none of them is
resolved from the deployment's network; and every answer and literal is vetted as before, so pages still reach only
public addresses, the private network allowlist being never such a session's
(`security::an_egress_is_checked_before_use_and_a_session_leaves_only_through_it`,
`proxy::tests::with_an_upstream_every_connection_goes_through_it_by_the_vetted_address`). An `https` upstream receives
its credentials over TLS verified against the public roots (`proxy/src/upstream.rs`).

**Browser to compositor.** Chrome reaches only its own Wayland socket, which offers no privileged protocol. The
compositor never maps client memory: it reads `wl_shm` pools with `pread` and accepts only regular files on tmpfs or hugetlbfs
no shorter than declared. The agent's virtual-keyboard keymaps must be such descriptors too, but are never read or
compiled: keys go through the seat's own keymap, and a few hundred bytes of XKB can make libxkbcommon allocate
gigabytes or abort.
It bounds:

- pool size and count, buffers, surfaces, pixel copies and live objects, across all of a socket's clients;
- buffer geometry;
- damage (past its bound, pending a commit or between frames, it collapses into the whole surface);
- commits a synchronized subsurface makes before its parent's commit applies them;
- rectangles per region and types per data source;
- popup positioners' coordinates and sizes, and a popup's chain of parents at each placement (every parent alive
  and already a popup or the toplevel at the root, at most the surface bound deep), before smithay adds them up;
- unused descriptors;
- keyboards a client creates (4), and the events it leaves unread (512 KiB of memory and 128 descriptors);
- requests per turn, and live protocol objects of every interface;
- the toplevel handles made for the agent, which change at most once per composition;
- clients per socket, and the display's descriptors (it sets its own limit, sized for every client's bound).

A client that crosses a bound is disconnected. Every pixel a viewer receives is copied into compositor memory before
it is encoded.

**Browser's sound.** PulseAudio runs in the browser container as uid A, so it holds nothing Chrome lacks: three
modules, no module loading by clients, no shared memory, no real-time scheduling, and its socket in a directory private
to the container. A compromised Chrome can take it over and gains nothing. What reaches the display is a FIFO in the
Wayland directory, which the browser mounts read-only, so it can write to the FIFO but never replace it; the display
creates it and checks it is its own FIFO. The display parses nothing in it: every byte sequence is valid sound. It
reads at most real time, so a writer that floods the FIFO is held to real time and heard like any sound; one that grows
its buffer (to the 1 MiB an unprivileged writer may) to run further ahead has what waits beyond 100 ms discarded
unheard, a bounded amount per turn. Either way the display does bounded work
(`audio::a_writer_flooding_the_fifo_costs_the_display_bounded_work_and_is_not_heard`). Sound goes only from the browser
to viewers: the page gets no microphone (a person's microphone goes only into their own recording, mixed on the
display), and audio capture stays blocked by policy, since the sound server's monitor of
the browser's own output would otherwise let a page with the permission record other tabs. The browser has no camera.
Notification and geolocation prompts show above the page, and only the person or the agent answers them; Chrome's
location request goes through the session's proxy like any other, and component updates stay off by policy. The
browser's time zone and languages are the deployment's (`ADMIN_TIMEZONE`, `ADMIN_LANGUAGES`), or, for a session that
leaves through an egress, that egress's; they are checked by the admin at start, by the controller for every session,
and by the launcher.

**Clipboard.** What the page copies reaches only the connection holding control, at the epoch of the copy, checked by
the display and again by the admin as it leaves
(`control::a_long_paste_arrives_whole_and_what_the_page_copies_reaches_the_holder_alone`); nothing copied while the
agent holds control is collected. While the person holds control, what the page copies goes to their clipboard, as it
would in their own Chrome, where the browser allows the write; otherwise a button offers it
(`client/src/ui/Session.svelte`). The client never reads the person's clipboard; a paste comes from their own paste
event.

**Downloads.** The display never opens a path the browser can write: the browser's launcher streams each download over
one end of a Unix stream socket pair, which the display checks (a Unix stream socket) and reads only with
`MSG_DONTWAIT`, a flag of each call, so the launcher cannot make the compositor block. The files global is granted once,
to the launcher, before Chrome starts, and never on the agent's socket. What the launcher tells the holder unasked (a
download offered, a file chooser opened or closed) is dropped while the holder's queue is full, never ending the
holder's connection, and so never its control; a download whose offer could not be queued is refused, and the end of one
that was (`file-gone`) is never dropped, one per offer queued or first read of one already gone. A download goes only to
the connection holding control, at its lease epoch, checked by the display and again by the admin, and only when it
began in that lease, as the launcher dates it (`download_began`), and, for a person, after their first press of a key
other than a modifier or lock, or of a button, paste or drop in it (the browser starts writing a download only once its
response begins): one the agent's work started ends with the agent's lease, and one beginning in the person's lease
before they did anything is refused, so neither reaches them. Nothing in the browser ties a download to the click that
asked for it, so one the agent asked for whose response begins only after the person's first press is taken as theirs
(asking before every download would close that, at a click each time). The launcher dates a download from its file's
birth time, or that of the name reserved for it, which renames keep, taken a coarse clock tick (10 ms) late, so a
person's own download Chromium begins within a tick of their press stays theirs (one the agent's work began within those
10 ms before the person's first press may pass for theirs); where the file system keeps none (tmpfs on older kernels,
such as Linux 5.15), from when it handles the file's creation, milliseconds later unless the launcher stalls across a
takeover and the person's first press; the admin gives that viewer a single-use 256-bit ticket, and its download
endpoint answers only the same login while that viewer still holds control at that epoch (the cookie is
`SameSite=Strict`, and a `Sec-Fetch-Site` other than `same-origin` is refused), checks the lease and the login again
before every piece, and errors instead of ending cleanly when anything is cut, so the person's browser never keeps a
partial file as complete (`files::a_download_reaches_the_holder_byte_exact_and_nobody_else`,
`files::a_download_fails_when_control_moves_and_is_not_offered_to_the_next_holder`,
`files::exclusive::the_agent_s_download_never_reaches_a_person_taking_control_and_ends_with_its_lease`). The response is
an `attachment` of `application/octet-stream`, `no-store`, never rendered by the admin's origin (`admin/src/api.rs`).
The person gets exactly the bytes of Chrome's final file or a failed download, never a mix of two of its writing
sessions. The size comes from the launcher's own DevTools pipe (`--remote-debugging-pipe`, descriptors only Chrome
inherits). On it the launcher enables only the `Page` domain of each page, for its download events, and opens the
`https` page the display asks for in a tab of its own, closing the others; it never changes Chrome's download handling.
A wrong size can only fail that download, since the response's last piece waits for the confirmed end. Inspecting pages
needs `DeveloperToolsAvailability` 1; the DevTools frontend stays refused by policy
(`security::devtools_shortcuts_open_nothing`), and without DevTools mode no other client has an endpoint. The browser's
tmpfs stays the memory bound; the forwarder only paces Chrome's network to the person
(`files::a_download_far_larger_than_the_browsers_memory_streams_at_the_persons_pace`). Chrome still blocks dangerous
file types.

**Uploads and the file chooser.** The file chooser portal belongs to the browser's launcher: owned before Chrome starts
without replacement, callable only by the browser's uid, and answering only callers the bus attests by process
descriptor to be Chrome's processes, so the DevTools agent (the same uid, another container) can neither ask the person
for files nor cancel Chrome's requests. Choosing a directory and saving several files at once are refused; a single save
is answered with a free name in the downloads directory, so it becomes a download. A page's own "Save as" is answered
with its single-file kind (MHTML), which Chrome writes in place into that name: it is delivered only once it ends with
the closing boundary its header declares, so a save cut short never reaches the person
(`files::a_page_saved_with_chromes_save_as_reaches_the_holder_as_one_file`). Uploads come only from the connection
holding control, at its epoch, in order and within a window the display acknowledges, so the display holds at most a
window per upload and never a file; the launcher stores them in its private tmpfs, created exclusively and never through
a link, and only a file that arrived whole is given to the page. The display counts what it keeps there within 256 files
and 960 MiB of that 1 GiB tmpfs, the newest replacing the oldest: an upload that failed, or that the display forgot
without the page ever having its path, is removed as soon as the launcher has stopped writing it; one the page was given
it may still read, so it stays until a newer upload needs its room. What goes first is what a page was already given,
oldest first; then the holder's oldest it has not used; never an upload still arriving, nor one a chooser's answer or a
drop names. The holder is told of each stored upload that went, and the admin page's client counts its batch failed when
one of its files did (`uploads` unit tests). A file a page was given and reads only later (on a form's submit) may be
gone by then if newer uploads needed its room: a finite tmpfs cannot keep every file a page may still read. A launcher
that cannot store an upload for want of space says so, and the upload fails. A drop offers only paths the launcher
stored for this holder, and waits for the page to accept before dropping; the drag-over before it offers placeholder
paths where nothing exists, and no input can drop it
(`files::a_file_given_to_the_pages_chooser_or_dragged_and_dropped_on_it_reaches_the_page_byte_exact`).

**The agent's files.** The admin keeps one link of its own to each running session's display (`Link::AgentFiles`,
`admin/src/agent_files.rs`), whoever holds control, opened once: one that fails is not opened again, and until the
session ends the agent's file tools then answer that it is gone, whoever holds control; while the agent
holds it, the display gives that link what it gives the person holding control: download offers, the page's file
chooser, and the answers to uploads. The display never sends that link media or sound, and applies only the file
messages a holder sends (reading and cancelling a download, an upload, the answer to a chooser); any other input on it
closes it, so it can never type, click, paste, drop or record. It takes the lease only while no person holds control:
once a person does, everything goes to them as before, and a takeover ends what the agent had (its downloads under way,
the files it sent, its single-use URLs, its open questions), though a file the page was already given it may still read
until a newer upload needs its room. The administrator's permissions, in `agent-files.json` in the admin's state volume
(mode 0600, replaced atomically), decide the rest: saving a download and sending a file into the browser each ask by
default (`ask`, `allow`, `deny`), read as the agent asks for a file's URL: a URL already given, and a transfer under
way, are not stopped by a permission changed since (a takeover ends them, the display dropping what comes at an earlier
lease; a caller that may no longer act is stopped at the next check, made before each piece: a piece already past it
still goes, so an upload whose last piece passed, or an empty one already started, may still be stored). A session's own
`downloads` and `uploads` features apply too, and its `uploads` alone decides whether the agent gives the files it sent
to the page's chooser, as it decides for a person; the public demo has none of it. An ask waits for the administrator's
answer on the session's page, up to 2 minutes, with the agent counted as at work, so opening the session to answer does
not take its control. The bytes travel by single-use URLs, each its own credential (whoever has the URL may use it, with
no login or token): a 256-bit ticket bound to the session, the caller who asked for it (whose right to act and reach the
session are checked again as it is used) and the agent's lease epoch, a chat's good only through that chat's own socket,
to be used within 5 minutes, at most 8 unused per session; while one is used, the caller's right to act and the lease
are checked again before every piece; a download's last piece waits for the browser's confirmed end, so a whole response
is always the whole file. A file the agent sends must be exactly the size it named (at most 512 MiB), under a plain name
(no path), and its bytes go no further ahead of the display's last acknowledgement than the display's window (256 KiB);
the admin lists the files as the display keeps them, and how many are sent has no bound of its own. A download the agent
saves reaches it as the browser wrote it: the redaction contract applies to tool results, not to file contents, which is
why saving one asks by default (`agent_files` unit tests,
`files::exclusive::the_agent_saves_a_download_once_allowed_and_gives_the_pages_chooser_a_file_it_sent`).

**Timeline.** Each session keeps what happened in it for the administrator (`admin/src/timeline.rs`): its agent's calls,
control changes, watching, the agent's files and asks, and the window title the display reports on the agent's files
link. Of a call it keeps an allowlisted summary, never its arguments: the tool, a click's button and the role and label
a batch step named, how many characters were typed (never the text), the named keys of a shortcut (a printable key alone
is counted, not named), a script's length, and how it ended, never what a tool said (an error can quote its arguments);
an unknown field is dropped. File names and labels are, like the agent's answers, scrubbed of what the person typed
before they are answered (`service::redacted`, on those texts alone), then cut to 200 characters (cut after, so a secret
cut short still matches whole), and a text too long to keep whole is not kept. The window's title is kept as the screen
shows it (the agent and the replay see it so), cut to 200 characters, unless it is the same as the last entry kept (two
pages of one title can leave one entry, a page whose title changes several; the display may skip changes when busy, and
a title may be kept again after a person's control hid it); the display sends no page title while a person holds control
(it may show what they are typing). A timeline holds 2,000 events or 256 KiB, the oldest dropped first, and is written
scrubbed, sealed with the replay (below), each minute while its session runs and as it stops. They are answered only to
the administrator with `Cache-Control: no-store`, and the public demo keeps none.

**Replay.** While the agent holds control, the admin records the session's screen (`admin/src/replay.rs`) as a
viewer of its own on the display, on a stream made to be kept (`Link::Archive`, which only the admin's side of that link
can send): the configuration, the whole screen as AV1 video and the cursor, with the agent's pointer. The recorder subscribes to the lease the admin keeps
(`State::files_lease`): it stops, and drops whatever comes after, as soon as the lease leaves the agent, which the admin
changes before the display learns of the grant and before any input of the person is applied, so no frame of a
person's control is kept; it starts again from a fresh picture when the agent holds control again. Each segment is
sealed with XChaCha20-Poly1305 under the session's own random key, bound to the session and the segment's number, and
written atomically under `replays/` in the admin's state volume, with its sealed timeline, label and index. That key is
kept in a sealed box (X25519) for the recordings' public key, so a session records with nobody signed in; the secret half
is kept wrapped by the key the password derives (`keys`), so they outlast a restart and only the password opens them
again, as saved sessions. The key the password opens decides: a public key changed on disk is put back as it unlocks, and
what runs is sealed anew. A password set anew, after the old one was lost, opens none, and they are deleted. Until a
password has made that key pair (an installation's first password login), what records has no sealed key, and a
restart removes it; from then on the public key is on disk, and what records is sealed with nobody signed in. Session ids, file sizes
and times, and which segments hold a whole picture, stay readable on disk: the limit needs them with no password at hand.
A session's key is in the admin's memory while the session runs or once opened since the admin started.

Together they stay within a share of the whole disk (`disk_percent`, 10% by default) and leave at least 1 GiB free; a write
over it first makes room, and a sweep each minute holds it when others fill the disk (a timeline's own write, at most 256
KiB, is held by that sweep). Whichever session would hold the most, the new bytes counted, gives up its oldest stretch, up
to its next whole picture; when each holds only its last, the one stopped longest ago goes whole; a segment still with no
room is left out, and recording goes on from a whole picture asked for at once. Only the administrator reads them
(`Cache-Control: no-store`) and may forget one at any time; a session started with `replay` off keeps its timeline alone,
and the public demo records nothing.

**Replay pictures.** `GET /api/sessions/{id}/replay/frames` gives a replay as JPEGs of the screen at the instants a range
and a rate name (`admin/src/frames.rs`), for a program that checks what an agent did, to the administrator alone, as the
replay. The admin decodes the recorded AV1 itself, in its own process (`admin/src/av1.rs`): what it decodes is what the
display sent, which a page that took the display over could shape, so the decoder is rav1d (dav1d ported to Rust,
without its assembly, eight-bit pictures only), memory-safe but for the calls into its C interface and its own audited
`unsafe` parts, on one thread, with one frame of delay and pictures of at most 3840x2160. A call names at most 10 minutes
at 0.1 to 5 pictures a second; it answers within 20 seconds with at most 30 pictures and about 8 MiB, the rest left to
`next_at`, holds at most 16 MiB of video not decoded yet, and two are made at once in the whole admin, a third refused
(503, `replay-busy`). A picture shows the agent's arrow where it last acted and nothing of a person's control, which is
never recorded; the answer is `no-store`, and what the program that asked does with the pictures is its own.

**The SDK's replay.** `mountReplay` (`client/src/replayer.ts`) plays a replay in a client's own page with nothing of its
own around it. It makes no request by itself: each index and segment comes through the client's `read`, so a client's
server decides which replays it relays and to whom, with the admin's routes behind it unchanged (administrator only,
`no-store`). A segment's answer is at most 8 MiB (`replay::SEGMENT_LIMIT`; the recorder keeps each at 4 MiB, a record
that would pass it sealing the segment first), and the player reads no more than that of one. It stores nothing in the
browser, and what it read is dropped on `destroy()`.

**Requests for a person.** An agent's `request_person` carries a reason from a closed set and a message of at most
300 characters, which the administrator's page shows as text (never markup) and the timeline keeps; it gives the agent
nothing but the session's `watch_url`, which needs the administrator's login. `wait_for_control` only waits and reads
who holds control. A token's `session_status` lists the session's last 5 calls (`recent_calls`): the same allowlisted
summaries the timeline keeps, scrubbed as its answers are, with the name of the token (or "local", or "admin") that made
each; only principals that reach the session (`App::reachable`) get it.

**Notifications.** The admin opens no outbound connection except to the webhook the administrator sets
(`admin/src/notify.rs`): one `https://` URL with no credentials in it, kept with its signing secret in
`notifications.json` (mode 0600). The admin verifies its certificate against the Web PKI roots built into it
(webpki-roots), posts only when a person is needed, and says no more than what to do: the event, the session's id,
label and `watch_url`, the agent's reason and message, or a file's kind (never its name, which can quote what a person
typed). Each post is signed with HMAC-SHA256 over its time and body, so a receiver can refuse a forged or replayed one.
At most 8 posts are under way at once, each waits at most 10 seconds and is tried at most three times; the demo sends
none. A webhook the admin cannot reach changes nothing else.

**Recording inputs.** A recording belongs to the connection holding control, view only included (a recording needs
the lease, not input), so any lease holder, and in the public demo any visitor, can send the display camera pictures as
JPEG (`record-camera`) and microphone packets as Opus (`record-microphone`) with a client of its own. The display
decodes them in its own process: pictures with zune-jpeg 0.5.15 (Rust, pinned), packets with libopus (C, built
from source and statically linked, called through `display/src/stream/opus.rs`). The admin relays them only from the
holder at the current epoch of a session with recording on, and the display checks the lease again. What bounds them:

- a picture is 1 to 60 KiB and a packet 1 to 1,275 bytes, or the message is refused as it is parsed;
- one recording at a time per session, taking pictures only if it was started with a camera and packets only if with
  a microphone, through a 128-entry queue to its worker that drops what does not fit;
- a picture within 50 ms of the last one the worker took, or stamped more than 2 s ahead, is dropped undecoded, and
  one whose header gives a side over 640 pixels is refused before its pixels are allocated
  (`display/src/stream/camera.rs`);
- a packet decodes to at most one 20 ms frame, and a longer one is refused;
- the worker runs at a lower priority than the compositor and the live encoders, within the display's CPU and memory
  limits ([topology](topology.md)).

The size bounds are proven by the protocol's `vectors::refuses_malformed_messages`, and a packet's decoding to one
frame and the refusal of an oversized or empty one by
`opus::tests::a_packet_decodes_to_one_frame_and_nonsense_is_refused` (unit tests); the fuzz targets `camera_picture`
and `microphone_packet` include the display's own decode functions, and libopus itself is fuzzed upstream (OSS-Fuzz).
Both decoders run in the display, which has no network and reaches only its own session's directories.

**Agent.** The privileged socket (foreign-toplevel lists, screencopy, virtual pointer and keyboard) and `cua-inject`
live in a directory only the display and the agent can enter. The admin sends the few lines the driver cannot (text
beyond ASCII, a click by element or window pixel the driver cannot deliver here, the stop at a takeover, [agent
compatibility](agent-compatibility.md#what-the-admin-does-around-the-driver)) on its own stream link, which the display
serves under the same rules within the agent's call. The lease gates the agent's input. While a person holds
control, the agent is blocked; a viewer opened while an agent uses the session (a call placed or running, or one in the
last 30 seconds) only watches: opening a session takes control only from an agent idle that long, and never stops one.
What the agent may still do then cannot hold the compositor: its virtual pointer
presses only mouse buttons (another code disconnects it), and a screen copy is made at a composition, one per
composition and at most one waiting per client, so a flood of them leaves the compositor responsive
(`hostile::a_screencopy_flood_keeps_the_compositor_responsive`). A
takeover waits up to 5 seconds for the in-flight call to end, and has the display stop at once what it plays for the
agent at a person's pace (a text half typed, a drag: the `z` line, taken from the admin alone), with every key and
button let go. If the call does not end, the agent container is killed and proven stopped. If that also fails, the
session ends.

`inspect_page` reads a page's structure in every session, over the launcher's private DevTools pipe, with no debugging
port: only for the agent while no person holds control, in an isolated world the page cannot see (no `Runtime.enable`,
no script in the page's own world), with a CSS selector as all the agent gives. A password field's `value` attribute is
left out, what a person typed is taken out of the answer as out of any tool's, and each answer is bounded.

`navigate` takes the tab that shows to an address, over the same pipe (`Page.navigate`), in every session: an address a
session may start at and no other (http(s), or `about:blank`), checked in the admin before anything is asked of the
browser. It takes a turn as a desktop call does, never while a person holds control, and a takeover gives it up before
control changes hands: a navigation not yet written to the browser is never written, and one the browser has is answered
for only once the browser said what it made of it, so nothing of it begins after. As with a script (below), one whose
exchange ended without the display's reply once the display was reached (its time ran out or the link broke; a `timeout`
outcome is a reply) keeps the session from changing hands or saving its profile from then on, and a takeover then ends
the session. The page taken is the one with the keyboard, or the only one that shows when every page said whether it
does; otherwise (several show and the keyboard is in none, or a page gave no answer and none has the keyboard) no page
is taken anywhere. Its optional read is `inspect_page`'s, with the same redaction; the timeline keeps the host it was
asked to go to (where it ended, after a redirect, is the answer's `navigation.url` when the page says it), redacted as
its other texts are, and nothing else of the address.

A passkey goes into a page over the same pipe, for an agent's one sign-in or one registration ([`passkeys.md`](passkeys.md),
`admin/src/passkeys.rs`, `browser/launch/src/passkey.rs`): the installation's passkey vault, configured by whoever runs
it, gives it (easi.run keeps none), and Chromium's virtual authenticator (the `WebAuthn` domain) holds it on the page
that shows alone. Only for an agent token's call, in a session that token started (revoking it stops the session) and that no saved
session's grant lets another token reach, with no chat beside it and no other call running as it starts, never
in the demo, never while a person holds control, and never in a session with Developer tools, where a debugger could read
the key: the launcher refuses there on its own knowledge, as it does scripts. The page must be the relying party's
(https, on its domain or below), checked by the launcher on the page that shows; Chromium applies WebAuthn's own scoping
to each ceremony. easi.run asks the browser to take the passkey out after at most 60 seconds, when the agent ends it,
when the page leaves the relying party, when its page goes, and before anyone else has the session (a browser that does
not confirm it leaves the passkey's operation unconfirmed, which the agent is told and which bars any handoff, other
passkey or chat until the session stops): a takeover, a profile's save and the
session's end each wait for the browser's answers to clearing the authenticator's credentials, removing it, and
`WebAuthn.disable`, none of which may fail, a person is never handed an idle session while
one runs (the operation reserves the session under the agent's activity lock, where an idle claim is decided), and a
session whose browser never gave that answer is stopped, as for an unconfirmed script. While it is in, the private key is in the admin's, the display's and
the browser's memory (a sealed file from the display to the launcher), and a browser a page took over could read it
then; it is in no log line (the link's frame that carries it has no `Debug` text), tool answer, timeline entry or replay,
and the admin overwrites the parsed copies it keeps once done (the vault's decoded answer among them; the serialized
request and answer, its HTTP and JSON libraries' buffers, and the display's and the browser's copies are freed without
being overwritten). A
refusal of the vault's to a request holding a key is passed on without the vault's words, which may quote it. The vault learns the token's id and the relying party, never the token. A
counted passkey's counter is reserved on disk before it goes in (1,000 of it, the passkey coming out once it signed
that many times), so neither a crash nor two sessions give it twice, unless a site had it sign past the range in the
moment before it came out (the browser signs before it says so)
(`passkeys` unit tests,
`agents::an_agent_registers_a_passkey_through_the_vault_and_signs_in_with_it_and_no_key_shows_anywhere`).

While a dialog of a page is open (its alert, its question, or the browser asking whether to leave it), the page runs
nothing, so it answers none of these. The launcher hears a dialog open and close on the same pipe
(`Page.javascriptDialogOpening` and `Page.javascriptDialogClosed`, events of the `Page` domain it already has on, which
it answers with no command of its own, keeping only that a dialog is open, nothing of what it says). A page whose dialog
is open is not asked; when no other page says it shows, a reading, a script or a navigation is answered at once that a
dialog is open, in the admin's own words, where it used to run out of its time with no word of why. A dialog in a tab
behind holds up no reading or script of the page that shows; a navigation, which must know which page shows, says the
dialog when that page does not have the keyboard, as the page with the dialog may be the one that shows. One that opens
on the page a script or a navigation is on ends that call, saying so. A navigation the browser holds unanswered (the
dialog is the page asking whether to leave it) is given up as a takeover gives one up: the launcher tries to stop it
(`Page.stopLoading`; with Chrome, measured, that cancelled the navigation, and either button of the question then left
the page where it was), and the call is answered only once the browser answered it, and the stop when that was written,
so nothing of it begins after. One the browser had already begun (`began`) may go on loading. A navigation a takeover is
stopping is left to its stop. A dialog already open when the launcher attached to its page is not heard: a reading then
runs out of its time as before. The dialog shows in the browser's window, where the agent reads and closes it as a
person does (`cdp` and `inspect` unit tests,
`agents::an_agent_that_asks_a_page_with_an_open_dialog_anything_is_told_so_at_once`).

While the browser shows more than one window (a page's popup, a site's app window), the display refuses the driver's
PID-targeted input: every window shares the browser's PID, so a key could reach another window than the one the agent
meant (`display/src/inject.rs`). Only a line that also names the window shown, by the display's own number for it, is
taken, and the driver sends one only for a call that names that very window (the keyboard while the browser has several
windows, in [agent compatibility](agent-compatibility.md)). To reach a window under it, the agent closes the one shown
with `close_window` (`admin/src/windows.rs`): the display asks the window
shown to close, as its close button would (its `x` line), naming no PID; it is refused while a person holds control, ends
nothing but that window, and the last one closing has the launcher open the browser again at the session's first page.

The launcher keeps a session's tabs to `BROWSER_MAX_TABS` (8 by default) over its private DevTools pipe: once Chromium
has restored its own (a saved session's, for 20 seconds after it starts), a new page target past the limit is closed as
it is created, never attached (tabs already open, those it restored past the limit among them, stay and count: none is
closed for the limit; and while a page the display asked to open is on its way, a new tab is admitted, and stays unless
that opening closes it: only the latest opening, made in time, closes the other tabs); a DevTools window is neither
counted nor refused. The display tells the admin on the agent's files link (`Link::TabRefused`), and the agent's next
tool result says why; which tab to close is the agent's.

A browser that reaches its memory limit loses a process to the kernel. Chromium marks its own for that choice: a page's
process most (`oom_score_adj` 300), its GPU and utility processes less (200), its browser process not at all (0). In
each case measured at a 2 GiB limit (a page filling JavaScript's heap, typed arrays, WebGL textures) the kernel ended
that page's process or the GPU process, which Chromium started again, and the browser and its session went on. The
launcher hears a page's process end on its DevTools pipe (`Target.targetCrashed`); when it was killed and the
container's own count of such kills grew (`oom_kill` in its cgroup's `memory.events`), it takes memory for the cause.
The display tells the admin (`Link::TabCrashed`), the timeline records it, and the agent's next tool result says a tab's
page crashed, whether the browser had reached its memory limit, and that its tab shows the browser's error page, to
reload or leave. Nothing reloads it for the agent. Chromium's back/forward cache is off (`chrome-flags`): it kept a page
left behind whole in memory (1.3 GiB for over three minutes, measured), counted against the same limit.

DevTools mode ([`agent-compatibility.md`](agent-compatibility.md)) is a per-session choice, off by default, for
`run_javascript`. A session a token starts has it only when the administrator let that token ask for it (a switch on
the token, `devtools` in `tokens.json`, written only while on; `PUT /api/tokens/{id}`), checked as the session starts;
the local MCP clients never may, and turning the switch off refuses the token's next start with DevTools while the token's running sessions
keep their mode, as does one the admin starts again after a restart (see Resume). A person who chooses it, or lets a token choose it, lets an agent run scripts in that session's
pages, where they can read a password field's value and what the page holds, so the redaction above does not cover what
a script does with them, and a debugging port listens, which a page may notice. The agent then runs as uid A in its own
container, in the browser container's network namespace (it shares the browser's PID namespace in every mode), where
the one listener is the launcher's DevTools endpoint, 127.0.0.1:9222: bound there before the launcher and Chrome moved
into their own namespace, it carries each connection unchanged to Chrome's DevTools on Chrome's loopback, and Chrome
inherits it too, only holding it, so the driver's check that the endpoint is Chrome's (a listener Chrome's processes
hold) still holds. The agent does not share Chrome's loopback, so the proxy forwarder is out of its reach
(`security::socket_inventories_show_only_the_intended_endpoints`). As Chrome's uid outside Chrome's user namespace, the
driver holds that namespace's capabilities, as the buses do: it may trace the processes started in it, which are
Chrome's (and the sound daemon's), whose DevTools it already drives, so it gains no more than a page that took Chrome
over; it cannot enter the namespace (Docker's default seccomp profile refuses `setns` without `CAP_SYS_ADMIN`), and the
launcher, started outside it, stays non-dumpable to it. Its main process
and the driver run execute-only binaries, so the kernel marks both non-dumpable and Chrome's uid gets `EACCES` on their
`/proc/<pid>/{root,fd,environ}` (`security::chromes_uid_cannot_reach_into_the_agent_through_proc`).

A script runs on the page shown: the admin sends it to the browser's launcher, which runs it over its private DevTools
pipe, and only in a session with this choice. It takes a turn as a desktop call does, and a person taking control makes
the launcher give it up before control is theirs: nothing of it is written to the browser after, though what the page
already began of it (a timer it set) goes on. A script that runs on without yielding keeps its page busy, for a person
who took control meanwhile too, until the browser ends it at its thirty seconds (the evaluation's own time limit, set as
it is sent: nothing is written for it later). A script whose exchange ended without the display's reply once the display
was reached (its time ran out or the link broke) keeps the session from changing hands or saving its profile from then
on (a later call's end does not prove its end), and a takeover then ends the session rather than share the page with it.

**CDP.** A person may start a session with CDP (the administrator's start dialog or `POST /api/sessions` with `cdp`;
never a token's session, a chat's, or the demo's, and the walled controller refuses it too), so Playwright, Puppeteer
or Selenium attach to it: DevTools mode, plus the session's CDP relay (see [topology](topology.md)), whose one port
Docker publishes on the host's loopback alone, its number shown on the session's bar. Whatever attaches there drives
the whole browser and reads everything it holds (cookies, saved logins, what a person types while they hold control),
outside the lease: a person's takeover does not pause it, and none of the agent tools' redaction applies to it. The
port takes no secret, since a client that attaches by address and port alone (Selenium's `debuggerAddress`) could
present none: **anyone on the host who can reach its loopback may attach**, so CDP suits a server whose local users are
trusted (adversary 5 is out of its scope); from elsewhere it is reached through an SSH tunnel. A port freed when a
session stops may be given to a later session's relay. Before a saved session is packed (`profile_save`) its relay is
removed, so nothing attached changes the profile after it is saved
(`security::cdp_reaches_chrome_on_the_host_s_loopback_alone` checks the relay's uid, its loopback-only port, a CDP
client reaching Chrome, and the port closing with the session).

Chrome's windows (a person's `Ctrl+N`, a page's popup after a click) stack maximized, the newest on top and focused,
and closing one returns to the one below. The driver's input for another window than the one shown is refused
(`control::a_new_window_shows_on_top_and_closing_it_returns_to_the_page`,
`agents::with_two_windows_the_keyboard_goes_to_the_one_shown_and_only_for_a_call_that_names_it`); desktop-scope clicks
and scrolls reach the window shown, and desktop-scope keys only the browser's one window.

**Viewers.** Input is accepted only from the lease holder's connection at the current epoch. The admin and the display
each enforce this independently. A watcher's input, a stale epoch, and an unknown message are refused or close the
stream.

**Admin application.**

- HTTPS, published on the host's loopback by `compose.yaml`; the public demo's admin publishes no port and
  listens on an internal network that only the tunnel joins (see [Public demo](#public-demo)).
- The direct path's UDP port (`admin/src/udp.rs`), which the admin answers on when `ADMIN_UDP_URL` is set, and which
  `compose.yaml` publishes on loopback unless `ADMIN_UDP_BIND` says every address (install.sh sets both when it knows
  the IPv4 address the person reached the server at over SSH, or `.env` sets the first). It carries only a viewer's media, the sound and the viewer's acknowledgements and keyframe requests;
  everything else stays on the WebSocket. Before a session is admitted, what is reachable there is QUIC's handshake,
  TLS 1.3 and HTTP/3 (its setup and requests):
  - An address QUIC has not validated gets a stateless Retry, so a forged source address gets one packet no larger
    than its own and no state; at most 8 attempts are under way at once, quinn holds at most 16 connections not yet
    looked at (buffering 64 KiB for each after its first packet), and at most 64 connections are open (past that, a
    new one is refused); each attempt has 5 s from its validated first packet to its admission, however busy it keeps
    its connection, and the admin closes the connection of an attempt it refuses or that runs out of time; no 0-RTT.
    wtransport's own logs, which trace what a peer sends, are kept to warnings whatever `RUST_LOG` asks.
  - The certificate is self-signed (ECDSA P-256), made in memory at startup, valid for 13 days and an hour and
    replaced every 6 days; the browser accepts only the one whose SHA-256 the viewer's own signed-in WebSocket gave it.
  - The request is admitted only with a ticket of 32 random bytes that the admin gave a viewer over its signed-in
    WebSocket, at most one at a time per viewer: taken once (whatever follows), within 10 s, while that viewer is
    connected and its login live, from the admin's own origin. Anything else gets a 404 and its connection closes.
    The admitted session belongs to that viewer's relay, and ends with it (logout, expiry, the session's end).
  - After admission the client may open one stream, of acknowledgements and keyframe requests only, 64 KiB ahead at
    most (a frame of another message, a second stream, a bidirectional one, or a datagram closes the session).
  A session's browser cannot reach the port: the installer's rule drops whatever a session bridge sends the server's
  own addresses, UDP included.
- One password, hashed with Argon2id, with backoff on failed logins. The person creates it in the admin's first
  screen, from the exact origin, and setting it opens a login. `admin init` sets it instead (for scripts), reading it from stdin in a one-off container with
  no network and no log; neither way replaces a password that is set.
- An optional second step at sign-in (`admin/src/second_step.rs`), offered right after the password is created and
  under Security after login; never in the public demo. With it on, a right password opens no login: it answers with
  a pending step, a random token kept only as its SHA-256, which lasts 2 minutes, opens one login and is dropped after
  five wrong codes. A code answers it:
  - from an authenticator app (TOTP, RFC 6238: HMAC-SHA-1, 6 digits, 30-second steps, one step either side), whose
    160-bit secret is drawn by the admin and does nothing until a code from the app confirms it. A code is taken once:
    the step of the last one taken is written before the login opens, and it and every older one are refused, also
    after a restart.
  - or one of the ten recovery codes, of 80 random bits each, shown once when the second step is turned on (with
    the app or the first passkey); the admin keeps only their SHA-256, and takes each out as it is used.

  Wrong codes count toward the same backoff as wrong passwords, and only an opened login resets it, so knowing the
  password buys no extra guesses at a code. Passkeys (WebAuthn, verified by webauthn-rs) sign in on their own, in place
  of the password and a code: every ceremony requires user verification, the relying party is `ADMIN_ORIGIN` (its host
  is the RP ID, and only that exact origin is accepted; an origin at an IP address offers no passkeys), each challenge
  is kept in memory and used once, a refused sign-in counts toward the backoff, a signature counter that does not move
  past the one stored is refused (for a device that keeps one; one that always reports 0 keeps none), and a passkey
  removed after its ceremony began signs in no more. Turning the app on needs the login; replacing it, adding a passkey,
  removing either and new recovery codes also need the current password, checked as a login checks it and counted toward
  the same backoff. Every change ends every other login, and is refused to a login that ended while it was asked. The
  second step lives in `second-step.json` in the state volume (mode 0600, replaced atomically) and is read again at
  every use; each change, and the reset, holds an exclusive lock beside it; a file that cannot be read stops the start
  and refuses sign-ins rather than turning the second step off, and a code whose use cannot be written opens no login.
  `admin reset-second-step`, run in the admin's container (which takes access to the server), removes that file for
  someone who lost their phone or passkey and their recovery codes: the password alone signs in again, at once. The
  admin logs no secret, code or credential, and webauthn-rs, which traces the credentials it handles, logs warnings at
  most, whatever `RUST_LOG` asks.
- A `__Host-` cookie (`Secure`, `HttpOnly`, `SameSite=Strict`) with a 30-minute idle and a 12-hour absolute expiry.
- An exact `Origin` check plus a CSRF header on every state change a login makes; setting the password and logging in
  (the second step's routes included), which come before there is a login, need the exact `Origin`; a WebSocket
  upgrade needs the exact `Origin` and a live login cookie (browsers send no custom header on an upgrade).
- Logout and expiry close the login's streams and revoke its lease.
- No Docker access.
- The page reaches only its own origin, the direct path's address, and, on an installation (`ADMIN_RELEASE`, which
  `install.sh` sets), `https://easi.run`: once per page load the administrator's browser reads `release.json` there,
  with no cookie or referrer, to say when a newer release is out, and then `changelog.json`, the same way, to say what
  it changed (shown as text, never as markup). The release an installation runs is told only to a
  login (`/api/me`), never on the open status.

**Agent tokens.** The administrator may create up to 32 bearer tokens for agents (never in the demo). Each is 32
random bytes; the admin keeps only its SHA-256, in `tokens.json` (mode 0600, replaced atomically), and compares a
presented token with every stored hash in constant time. A token reaches only the agent API (`/api/agent/`) and the MCP
endpoint (`/mcp`), and through them only the sessions it started, those running from a saved session that allows it,
whoever started them, and the temporary runs the administrator let it reach as they started them (that run alone; `agents` in the
start, listed with the run in `GET /api/sessions`, and kept with it when the admin starts it again after a restart;
stopping the run yourself, or revoking the token, withdraws it): every session records the principal that started it (the administrator, a token, the local MCP
clients, or a demo visitor) and the saved session it runs from, if any (`admin/src/app.rs`); that saved session's
allowed list is read again at every request, and by a call waiting for its turn once it is admitted, so taking a token
or the local clients off it withdraws their reach to the runs someone else started, while the runs they started stay
their own, calls waiting in them included; and only the administrator reaches every one. The
viewer stream, downloads, takeovers, settings, the network simulator and token management stay behind the login. A
bearer request with an `Origin` other than the admin's own is refused. Its tool calls go through the same call service
as the administrator's (`admin/src/service.rs`): one at a time, blocked while a person holds control, and redacted
(field names and driver errors included).
Revoking a token refuses it at once and writes the revocation before its sessions are stopped; should that write fail,
the administrator is told so and it is written again every few seconds, but a restart before it succeeds accepts the
token again. A session still starting for it is stopped instead of listed, and a call waiting for its turn is refused
once admitted. A token carries 256 random bits, so
guessing one is out of reach however fast it is tried; a failed bearer check is answered `401`, and failures never
slow the administrator's login or a valid token.

**Local MCP.** `admin mcp`, run in the admin's container (`docker exec -i`, over `ssh -T` from another computer),
relays an MCP client's stdio to a Unix socket in the admin's state directory: mode 0600 in a 0700 directory, and the
admin answers only a peer with its own uid (`admin/src/local.rs`). Its clients share one principal, `Local`, with
a token's rights: the agent tools, and only the sessions local clients started, those running from a saved session
that allows `local`, and those the administrator let `local` reach as they started them; but they never start one with
DevTools of their own asking. It needs no token, port or
certificate, and reaches the admin only for someone who may already run commands in its container. `ADMIN_LOCAL_MCP=0`
turns it off; the demo never serves it.

**Persistent sessions.** A session may be persistent: it starts from a saved session, which is a saved Chrome profile,
and its stop saves that again, so the person's logins on any site, site data, history and preferences carry over
(`admin/src/profiles.rs`, `admin/src/keys.rs`, `browser/launch/src/profile.rs`; never in the demo): what Chrome keeps
when it closes, and, since a resumed run reopens the pages the last one had open (`--restore-last-session`), the
cookies with no lifetime Chrome keeps for pages it reopens (a login a site keeps only until the browser closes), but
not Chrome's caches. Within one run, a Chrome that closed and opens again at the session's first page has dropped
those cookies (`profiles::a_saved_session_brings_back_a_cookie_with_no_lifetime_with_its_pages` and
`profiles::chrome_opened_again_in_a_session_keeps_its_lasting_cookies_and_drops_one_with_no_lifetime` end to end). The code and the administrator's API (`/api/profiles`) call a saved session a profile; the
agent API and MCP call it a saved session. What keeps it:

- *The keys.* The key-encryption key (KEK) is Argon2id (the password hash's parameters: 19 MiB, two passes) over the
  administrator's password and a random 16-byte salt of the installation's own (`key-salt`, beside the password hash),
  so it is independent of that hash. Each saved session has a random 256-bit data key, stored only wrapped by the KEK with
  XChaCha20-Poly1305, the profile's id as associated data. Its archive is sealed with its data key by
  XChaCha20-Poly1305 in the STREAM construction (64 KiB chunks, the last flagged, the profile's id as each chunk's
  associated data, a random nonce prefix drawn at every save), so a chunk changed, moved, dropped or added, or an
  archive cut anywhere, does not open (`keys` unit tests).
- *What is on disk*, in the admin's state volume: `key-salt`; `profiles.json` (each saved session's id, name, wrapped key,
  the tokens allowed to use it, and when it was created and last saved, at what size; mode 0600, replaced atomically);
  `profiles/<id>.bin`, each sealed archive (mode 0600, written beside it and renamed over it once whole); and
  `replays/` (`vault`, the recordings' public key and their secret key wrapped; each session's `key`, sealed for it, and
  its sealed `summary`, `timeline`, `index` and segments, see Replay above) with `replay-quality.json`. Neither
  the KEK nor a data key is ever written in the clear or logged, nor what a saved session holds: a restore or a save that
  fails logs why, which may name the file it failed on.
- *When the saved sessions are unlocked.* Setting the password, a password login, and with the second step on, a login
  once its code is right (the KEK waits with the pending step until then) derive the KEK; so does unlocking them, below.
  A password confirmed for a security setting (a passkey, the second step) derives none. The admin holds it
  in its memory only (the admin is non-dumpable and runs without swap), from that login until the admin stops; logging out keeps it, so agents
  can resume saved sessions while the person is away. A passkey sign-in checks no password and derives none: after a
  restart, the saved sessions stay locked until the password is entered once to unlock them, checked as a login
  checks it and counted toward the same backoff. While locked, making a persistent session or resuming one is
  refused (`423`); everything else works (`auth` and `api` unit tests). A password set anew, after its file was
  removed, opens none of the saved sessions made under the one before: they say so, and are deleted and made again.
- *Who resumes one.* The administrator, every saved session; an agent token or the local MCP clients only the saved
  sessions that allow them (none at first): `list_saved_sessions` (`GET /api/agent/saved-sessions`) lists only those,
  and any other answers "no such saved session", the same as an id that is no saved session's (`profiles` and
  `agent_api` unit tests, `profiles::a_login_carries_over_through_a_saved_session_and_a_token_resumes_only_one_it_is_allowed`).
  Revoking a token takes it off every saved session. One running session at a time resumes a saved session, so
  Chrome never has two writers; the tokens and local clients that saved session allows reach that run as their own
  while they are allowed, whoever started it (`app` unit tests): they see it in `list_sessions`, drive it, waiting
  while the person holds control, and may stop it, which saves it. A run they started stays theirs either way.
- *Its way to the browser.* At the session's start, before Chrome starts, the admin opens the archive chunk by chunk
  and streams what it opens through the controller's `profile_restore`, which runs the launcher's `profile-restore` in
  the browser container as its own uid (no new mount, privilege or network; the controller's exec guard holds its
  command, user and streams); at the stop, `profile_save` runs `profile-save`, which has the launcher close Chrome with
  `Browser.close` on its private DevTools pipe (as a person quitting it, which writes its cookies and storage out; a
  Chrome without its pipe is sent SIGTERM, which leaves its last cookies unwritten, so that save fails and the profile
  keeps its last save), then streams the profile back, without Chrome's caches (a site's Cache API storage included,
  which its pages must fetch again), crash reports, locks, and the count Chrome keeps of what each site's own files
  hold, and the admin seals it as it arrives. (Every Chrome the launcher starts, on a restored profile or again in a
  session, starts without that count and measures the files: one left below them once had a site refused every write,
  `profiles::a_sites_own_files_are_counted_again_each_time_a_saved_session_is_resumed` and
  `profiles::a_sites_own_files_are_counted_again_by_a_chrome_opened_again_in_a_session`.) In between, the
  plaintext is in the browser's tmpfs, inside its memory limit (no swap, no core dump); while it streams, it passes in
  64 KiB pieces through the memory of the admin and the controller, both non-dumpable and without swap
  (`memswap_limit` in `compose.yaml`), and of Docker's exec stream in the Docker daemon, whose memory the host's swap
  settings govern; it is written to no file.
- *Pages write the profile*, so `profile-restore` takes the archive as untrusted: it makes only directories and regular
  files, each created exclusively and never through a link (it makes none), at relative paths of plain names (no `..`,
  `.`, empty name or leading `/`), each directory before what it holds, at most 100,000 entries, 1,024-byte paths and
  32 names deep, into a directory of its own that it moves into place whole once the archive's end arrived; anything
  else fails the restore and the session (`browser-launch` unit tests on crafted archives).
- *Bounds and failures.* An archive holds at most 512 MiB (Chrome evicts what sites store beyond 256 MiB together; a
  profile that had opened sixteen major sites packed to 26 MiB); a larger save is refused and the saved session lists why. A
  save that fails (Chrome not closed within 20 seconds, a browser that ended, a full disk) keeps the archive from
  before, as does a session that ends without a save: one whose start failed, or that ended without its stop (a crash,
  a power loss). The admin, stopped (an update, a restart), stops and saves its persistent sessions first
  (`service::save_before_exit`, up to 110 seconds).
- *Sessions that start again.* Stopped so, the admin keeps the sessions that run, persistent or not, to start them
  again (`admin/src/resume.rs`): a person's control ends and what they were typing joins the redactions, the agent's
  call under way ends or its agent is stopped, then the browser's profile is saved as above: a persistent session's
  into its saved session, under that saved session's own key; any other's into `resume/<id>.bin`, sealed
  (XChaCha20-Poly1305) with a key made for that stop. A record of what starts the session again goes into
  `resume/<id>.json`, sealed with that stop's key under its own name: its page and settings, who started it, its
  egress, and its redactions, which hold what a person typed in it. That key is itself sealed for the recordings'
  public key (`resume/<id>.key`, see Replay): the admin needs no password to keep a session, and only the password
  opens one. A session's record is written last, once its browser's profile is on the disk: a session whose save
  fails, whose agent cannot be stopped, or that the stop's 110 seconds do not reach, leaves no record and does not
  start again; one whose record was written does, even if the stop was cut short after it. Without that key pair (no
  password ever made it), and in the demo, nothing is kept. For this, `profile_save` is allowed in any session but a
  walled one; `profile_restore` stays for a session started to wait for one. Once the password opened the recordings,
  each session starts again as any start would be allowed to (but a token's run keeps its DevTools mode, and a
  temporary run the grants the administrator gave agents as it started, a token among them reaching it only while it is live and the local MCP
  clients while their socket is on; a saved session's run
  follows that saved session's list as it is then): for its recorded principal, refused for a token revoked
  since, a saved session deleted or no longer theirs, or an egress that is gone, never direct in its place; under a
  new id (the stopped run keeps its timeline and replay under the old one), its redactions in place before anyone
  reaches it. What was kept of a session is removed once it started or was refused, its record first; a start refused
  only for want of a place, or because the admin was stopping again, keeps it and is tried again; a record a later
  release wrote, which this one cannot read, is left for one that can; a stop someone asks for removes it. Whatever
  still waits 30 days after it was written is removed the next time the admin starts. Until the password, an id a
  session had answers that it waits (`session-waits`), to whoever names it, which tells an id that was a session's
  from one that never was; after it, which session it is now (`session-resumed`) only to who reaches that session. An
  admin that is killed, or loses power, stops no session and keeps none. A session that had a chat open opens it again:
  its record holds that chat's account by its id, and the chat starts as the administrator's own would, with that
  account and in the place of its home the session kept (its saved session's, or the id it first had), where the
  program opens the conversation it last had (`codex resume --last`, `claude --continue`, `agy --continue`,
  `muse resume --last`); an account removed since, or
  a chat that does not start, leaves the session running without one, and the sidebar says so (`resume` unit
  tests; `profiles::exclusive` and `chat::exclusive` end to end).

Chrome on Linux encrypts cookies with a key from the desktop's keyring, which the container has none of; it runs with
`--password-store=basic`, Chrome's fixed key, so a restored profile reads its cookies. Inside a session they are kept
by the session's isolation, as everything Chrome holds is; at rest, by the archive's encryption.

The controller serves only the admin's uid. It refuses any operation, image, mount, namespace, capability, device, or
identity outside its fixed templates, and any session past `CONTROLLER_MAX_SESSIONS` (1 to 16, default 16), so a
faulty or compromised admin runs no more sessions than that cap, each within its template's CPU, memory, and process
limits, and no more than four egress checks beside them, each within the check template's.

**What the agent learns of the person.** After a takeover, text of four characters or more the person typed or pasted
is replaced by `[redacted]` in every later result the agent's caller receives, matched as written and as a page shows
it as text of its own (without the white space around it, each run of spaces, tabs or line breaks as one space, for
a typed value, each line of a paste, and a paste without its line breaks): what they
pasted, what they typed as the relay follows it through their edits until they leave the value (Enter, Tab, a click,
Escape or a move), and every four-character piece of it wherever an edit cannot be followed. In the accessibility
tree the driver returns, a password field's value is replaced by `[redacted]`. The set holds at most 512 KiB; once it
is full, every later agent result is replaced by a notice that holds nothing of the page. While a person holds control
(a viewer that opened the session holding control does: it may type at once), the agent's calls that read or act on
the page are refused, so it gets no screenshot of that time; after it, a screenshot is passed on as the driver returns
it and shows the page as the person left it. `inspect_page` (`admin/src/inspect.rs`) asks the page
for more of each text and attribute than it returns, by as much as is recorded, and cuts them only after the redaction,
and once anything is recorded it decodes its HTML's escapes first, so what was typed is recognized in both. The agent's
file tools take it out of the file names they report alone: the rest of those answers is easi.run's own, and a word the
person typed must not break their URLs. The redaction set lives in `admin/src/redact.rs`: the viewer
relay (`admin/src/relay.rs`) records what the lease holder types and pastes, and the one agent call service
(`admin/src/service.rs`), which the administrator's page, the agent API and the MCP endpoint all use, filters every
agent result through it. A new input path must record its text there too, and a new way to call the agent must go
through that service.

## Chats

A session's chat (`admin/src/chat.rs`, [topology](topology.md)) runs a person's own Claude Code, Codex, Antigravity (`agy`) or Muse
Code (`muse`) beside the session.
The program is the vendor's, unmodified, from the vendor's own installer, in the account's home; it signs in there by its own
flow and the admin never reads that home (what an account has of a session is moved to the session's own keeping by
the chat's own image, see below). The home is not sealed by the saved sessions' key: it is what the program would
keep on any server, readable by whoever can run Docker here.

- **What it reaches.** The MCP socket for that chat, as `Owner::Chat`: that session and no other, whatever saved session
  lists allow, with no way to start, stop or resume one. Its calls are blocked while a person holds control, as every agent's.
  Its results are redacted as every agent's are. Its screenshots go to the account's provider, which is said where it is opened.
- **Its container.** Non-root, no capabilities, read-only root, no Docker socket, no network: only its own proxy, which holds
  the browser's default proxy rules (public addresses, port 443; never the private network allowlist), and two read-only socket directories. Every program is
  started to run its commands and change its files without asking first (`runner/chat`): Codex with its
  approvals off and its own sandbox off, which needs user namespaces this container refuses; Claude Code and
  Antigravity with their permission prompts off, as the container's own user, never root; Muse Code with its approvals
  and its own sandbox off, for the same reason as Codex's. Antigravity and Muse Code are told of this chat's MCP server
  in their own settings in the home (`agy mcp add`, `muse mcp add`) before each start; a folder they trust can add
  more of its own, or one of the same name in this chat's place (below). A chat that comes back with its session is started
  the same way, with nobody at its terminal: for that, Codex also looks for no update as it starts (it would stop to
  offer one; its installer is how it updates here). A chat that starts five minutes or more after its account's last
  look for a newer release, with no other chat of that account running (an update could remove a release another
  container's program still runs from), looks again first, with nobody to answer, ended after two minutes and killed
  with all it started ten seconds later (Codex's installer, `claude update`, `agy update`; Muse Code's launcher fetches
  each release as it starts), and starts the program installed should that fail; what was typed before the program
  starts is dropped. For the same reason Claude Code's and Antigravity's own updaters, which would run beside them, are off. A screen of the program's own that
  waits for an answer still waits for a person: a sign-in that ended, a newer model it offers to move to, a folder it
  asks to trust. Its other defaults in a chat (answers to the
  point, no recap or animation for a terminal nobody watches, no usage metrics sent) are in the image's
  `/etc/codex/config.toml` (`runner/codex.toml`), which an account's own configuration overrides. What bounds them is this container. Its files go by its own loopback to a socket of the admin's that answers only their single-use
  URLs: a chat's URL is good only through that socket, so it opens nothing elsewhere, though its provider sees it.
  The page it works on
  can steer what it does, as with any agent, and what it can then reach is that: the account's home, the session and
  its folder, and the public internet. An account open in several sessions has one home, so a chat steered that way can also read what the
  others keep there and change what they run next; it never gets their MCP sockets or their proxies.
- **Chats that collaborate.** Off as a chat starts; the administrator turns it on, for that chat until it ends, in its
  panel (`PUT /api/sessions/{id}/chat/collaborate`). A chat that collaborates is given `list_chats` and `send_message`
  (`admin/src/collab.rs`), and nothing else of another session: the other chats that collaborate, by their session's
  id, program, account name and saved session's name, each named by its session and which chat of it (so a name given
  out never reaches a chat that took its place), and a message, one at a time from each chat, to one of them, typed
  into its program as a paste (`runner-say`, control characters taken out but for line breaks and tabs, at most 16
  KiB) with up to 16 regular files of the sender's session folder, each at most 256 MiB (`runner-send` reads only a
  file there, as the one it opened is found to be), kept in the other's folder as `inbox/<sender>/<name>`
  (`runner-receive`, never through a link nor over another file). Only while the other's program runs, as
  `runner-chat` marks it from just before it starts the program until it stops: not while it installs or updates it.
  Both must be the chats it began with and still collaborate before each file and before the text, and each of these
  runs ends within its own bound (30 s to type, 4 minutes a file, a file cut short as soon as either is turned off)
  whatever its chat does; one message at a time to each chat, and four in all. Codex is told a tool here may take six
  minutes (Claude Code waits longer of itself); Antigravity's and Muse Code's own limits may give up on one sooner,
  while it is still delivered. It is typed as a person would type it: into what a person has typed there and not sent
  yet, which its Enter then sends, or into whatever screen the program shows; and a program that does not take pastes
  as such gets each of its lines as its own Enter. No token, the local socket or the agent API has these tools. What a
  collaborating chat is told can steer it as a page can: a page that steers one chat can, through it, ask the others
  for what their own sessions, accounts and folders reach, and send them files, so every chat that collaborates trusts
  all the others. The message says which chat sent it, and the instructions tell each program that a message is
  another agent's, not the person's.
- **The session's folder and its conversations.** Every account's chat in a session works in one folder, its place's
  (a saved session's, in each of its runs), and the conversations had there are kept with the place, once, where every
  account's program reads them (`runner/settle`). That is what they are for: an account that takes over reads what
  another's program wrote and what was said to it, and that goes to the new account's provider. Before a chat
  starts, a container with the other accounts' homes, the folder and the keep, no network and no program of any
  vendor moves what each has of the place there; nothing else of a home is touched, and logins stay in each
  account's home, which no other account's chat ever mounts. The pictures a tool showed Claude Code are taken
  out of its conversations kept there (`runner/lean`), which is the one change made to what a vendor's program
  keeps. Antigravity's and Muse Code's conversations are not moved there: each keeps them in the home, Antigravity
  in a database of its own and Muse Code in its own logs, by the folder's path, so they stay with the account that had
  them, and go with it when it is removed. A page that steers one chat can leave files there for
  the next chat to read, and can change the conversations kept there. Each program also reads a folder's own settings
  once its account has trusted that folder (the screen that asks waits for a person): Claude Code's, Codex's,
  Antigravity's and Muse Code's project settings, hooks and MCP servers among them (Muse Code reads Claude Code's
  project instructions and MCP servers too). So settings a steered chat wrote into the session's
  folder can run commands or reach MCP servers in the next account's chat there, in that account's container and with
  its home, once that account trusts the folder. Trusting a session's folder is trusting every chat that worked in it. As the home, they are not sealed by the saved
  sessions' key; they outlive the chat, the session and the accounts, and only the uninstall removes them.
- **The terminal.** Only the administrator's login, checked at the origin and for as long as it lasts, reaches it. What it shows
  is untrusted: its links open only as web pages, and it may write the viewer's clipboard but never read it.
- **Limits.** Each account's disk use is not bounded, and a chat's memory is beyond what the number of sessions at once counts.

## Public demo

The live demo at easi.run runs this stack in demo mode (`ADMIN_DEMO_SECONDS`; its deployment is
[`demo/compose.yaml`](../demo/compose.yaml)), and it is in scope ([`SECURITY.md`](../SECURITY.md)). What it changes:

- **Logins without a password, with a deadline.** Opening the demo starts a visit whose login needs no password. The
  login ends at the visit's deadline (`ADMIN_DEMO_SECONDS`, 300 s there) or on logout, and the visit's session is
  stopped then; a visit whose browser nobody has watched for 30 seconds ends early. Everything an administrator does
  (more sessions, settings, egresses, the network simulator, agent calls, other visitors' sessions) is refused
  ([`admin/src/demo.rs`](../admin/src/demo.rs)).
- **One place per client, told apart by the tunnel.** A client is an IPv4 address, or an IPv6 /64 network, taken from
  the `CF-Connecting-IP` header Cloudflare's tunnel sets at its edge; a request without it is refused. Each client
  holds at most one place (a visit starting, under way, or being cleaned up after) and starts at most 10 visits in
  10 minutes. The admin trusts that header, so it is reachable only through the tunnel: it publishes no port, and its
  only network, `origin`, is internal and joined by nothing but the tunnel.
- **Framing.** Only the origins in `ADMIN_FRAME_ANCESTORS` (easi.run's landing) may frame the demo, through the
  `frame-ancestors` directive of its Content-Security-Policy. Outside demo mode the admin refuses that variable, and no
  page may frame it.
- **The walled garden.** With `CONTROLLER_BENCH_FIXTURE_ONLY=1`, every session proxy sends every destination, whatever
  name or address the page asks for, to the one internal pages server ([`demo/nginx.conf`](../demo/nginx.conf)), and
  the session networks are internal, so not even a proxy fault reaches out; the controller refuses to start unless the
  pages server's network is internal too. Chrome accepts that server's self-signed certificate by its pinned key
  (`CONTROLLER_BENCH_SPKI_FILE`).
- **An age limit the admin cannot lift.** `CONTROLLER_MAX_SESSION_SECONDS` (360 s there) stops any older session,
  whatever the admin does, and at start the controller removes everything an earlier run of the installation left.
  The controller accepts that variable only in the walled garden.

## Evidence

Every item is proven by a test against the running stack (`scripts/e2e.sh`, see [CONTRIBUTING](../CONTRIBUTING.md))
unless noted.

| Requirement (design §4) | Test |
|---|---|
| 1, 2: no root, capability, device, or writable root; distinct uids; the browser shares only the Wayland directory with the display, read-only | `security::containers_run_unprivileged_with_distinct_identities`; for capabilities, devices and read-only roots, `controller/tests/docker.rs` against the real Docker Engine (`scripts/e2e.sh` runs it whenever the controller can be affected) |
| 3: socket inventories; no UDP in `browser` or `display` | `security::socket_inventories_show_only_the_intended_endpoints` |
| 4: no direct egress from the browser; private (by default) and loopback refused through the proxy, also by a rebinding name | `security::the_browser_reaches_nothing_but_the_proxy`; `proxy` unit tests |
| The private network allowlist: only what a rule names, on its ports, plain HTTP to it included, one request a connection; special addresses (cloud metadata included) refused whatever it names, and a name's answers checked at each request | `egress` and `proxy` unit tests (`destination`, `tests`); `controller` unit tests; `security::an_allowlisted_private_site_opens_in_plain_http_past_chrome_s_warning` |
| 5: the controller's closed set; no Docker access for the admin | `security::the_controller_refuses_everything_outside_its_closed_set`; `security::containers_run_unprivileged_with_distinct_identities`; `controller` unit tests |
| 6: uid A cannot reach the privileged socket; Chrome's socket has no privileged global | `security::the_privileged_socket_is_out_of_the_browsers_reach`; `hostile::a_connection_from_another_uid_is_refused` |
| 7: every decoded byte comes from compositor-owned pixels or the sound's samples; a flooded sound FIFO costs bounded work | by construction (`display/src/shm.rs`, `display/src/compose.rs`); `hostile::a_pool_truncated_before_the_frame_disconnects`; `audio::a_tone_in_the_page_reaches_the_viewer_as_opus_and_stops_after_it`; `audio::a_writer_flooding_the_fifo_costs_the_display_bounded_work_and_is_not_heard` |
| 8: a modified watcher injects nothing | `control::a_modified_watcher_injects_nothing_and_a_revoked_lease_is_refused` |
| 9: only the holder at the current epoch injects | the same test; `control::the_lease_is_revoked_when_its_holder_disconnects` |
| 10: hostile clients; one hour of fuzzing per parser | `tests/tests/hostile.rs`; the fuzzing run below |
| 11: Chrome's sandbox; internal schemes blocked by policy | `security::chromium_keeps_its_sandbox_and_blocks_internal_schemes` |
| Egresses: the administrator's alone, credentials never answered, saved and used only after a passed check, held by their sessions; the check's template and bound | `admin` unit tests (`egresses`, `api`); `proxy` unit tests (`check`, `upstream`); `controller` unit tests (`ops`, `template`, `request`); `security::an_egress_is_checked_before_use_and_a_session_leaves_only_through_it` |
| 12: setting the first password once, CSRF, expiry, logout closing streams, crash cleanup | `admin` unit tests; `admin/tests/cli.rs`; `security::logout_closes_live_streams`; `security::exclusive::a_restarted_admin_removes_what_the_last_run_left` |
| 13: the UDP port admits only a live ticket of a connected viewer, from the admin's origin; the session's media, and the fallback to the WebSocket | `admin` unit tests (`udp`, `main`); `udp::the_port_admits_only_a_live_ticket_from_the_admins_origin`; `udp::media_take_the_direct_path_and_its_keyframe_requests_are_answered_there`; `udp::a_lost_session_brings_the_media_back_on_the_websocket_in_a_new_epoch`; the admin's one UDP socket in `security::socket_inventories_show_only_the_intended_endpoints` |
| The second step: TOTP vectors, codes used once, recovery codes hashed and used once, the shared backoff, the pending step's expiry, the password for every change but turning the app on, passkeys with user verification at the exact origin, `admin reset-second-step` | `admin` unit tests (`totp`, `second_step`, `auth`, `api`); `admin/tests/cli.rs`; `security::exclusive::the_second_step_signs_in_with_a_code_and_turns_off_with_the_password` |
| Agent tokens: their own sessions, the runs of the saved sessions that allow them and the runs the administrator let them into only, nothing behind the login, takeover with no image item after it, revocation, DevTools only when allowed (that a run the admin starts again keeps its mode, and a temporary run its agents, by inspection of `admin/src/resume.rs`) | `admin` unit tests (`tokens`, `app`, `mcp`, `api`); `agents::the_administrator_lets_a_token_into_a_run_and_lets_it_start_sessions_with_developer_tools`; `agents::a_token_reaches_neither_another_s_sessions_nor_anything_behind_the_login`; `agents::a_person_s_takeover_pauses_a_token_s_tools_until_they_give_back`; `agents::exclusive::revoking_a_token_stops_its_sessions_and_one_still_starting` |
| Persistent sessions: the key hierarchy, locked until a password since the start, tokens only on the saved sessions that allow them, one running session per saved one, the archive's bound, safe unpacking of a crafted archive, a login carried over | `admin` unit tests (`keys`, `auth`, `profiles`, `api`, `agent_api`); `browser-launch` unit tests (`profile`); `controller` unit tests (`template`); `profiles::a_login_carries_over_through_a_saved_session_and_a_token_resumes_only_one_it_is_allowed` |
| Local MCP: the admin's uid only, its own sessions, the runs of the saved sessions that allow it and the runs the administrator let it into only, never DevTools of its own asking, off in the demo | by construction for the uid (`admin/src/local.rs`); `admin` unit tests (`local`, `app`, and `main`'s `the_local_mcp_socket_is_on_by_default_outside_the_demo_only`); `admin/tests/cli.rs`; `agents::a_local_mcp_client_starts_a_session_and_calls_its_tools_over_admin_mcp` |
| Redaction of what the person typed or pasted | `admin` unit tests (`redact`); `control::takeover_waits_for_the_in_flight_call_and_blocks_the_agent`; `control::the_holders_clipboard_pastes_once_and_the_agent_reads_it_redacted`; `control::give_back_follows_a_64_kib_paste_and_a_full_redaction_set_hides_what_the_agent_reads`; `control::a_fresh_session_opens_holding_control_and_takes_input_at_once` |

### Fuzzing

The targets live in `tests/fuzz` and run with libFuzzer through `cargo fuzz` (`tests/fuzz/run.sh SECONDS`). Every target
ran for 3,600 seconds, in parallel, with no crash, timeout, or out-of-memory: the first four on 2026-10-20 (`message` as
one target for each direction), the recording's two on 2026-10-24:

| Target | Parser | Runs |
|---|---|---|
| `message` | the wire protocol, client to server and server to client (including `config` and its codec) | 1,189,667,781 and 1,126,324,129 |
| `link_frames` | admin-display link frames and the bounded frame reader | 39,764,158 |
| `tile_records` | tiles messages: the records stream inflated under its declared length, then decoded | 71,947,572 |
| `websocket_frames` | WebSocket framing as the admin reads it | 19,847,567 |
| `camera_picture` | a recording's camera pictures, decoded as the display does (zune-jpeg) | 72,327,539 |
| `microphone_packet` | a recording's microphone packets, decoded as the display does (libopus) | 137,739,249 |
