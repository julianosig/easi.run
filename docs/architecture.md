# Architecture

A walk through the code, following a frame from Chrome to the viewer's canvas and a key press back. The
[design](design.md) states the requirements; [`topology.md`](topology.md) lists the containers, their uids, mounts,
networks, and CPU, memory and process limits; [`security.md`](security.md) explains why the boundaries sit where they do.

## Repository layout

| Path | Language | What it is |
|---|---|---|
| [`display/`](../display) | Rust, a small C shim | The headless Wayland compositor and the per-viewer encoder |
| [`protocol/`](../protocol) | Rust | Wire protocol between the viewer and the display, the admin-display link framing, golden vectors |
| [`client/`](../client) | TypeScript | The viewer (WebCodecs, WebGL2 or Canvas 2D), the admin page, the benchmark page |
| [`admin/`](../admin) | Rust | The HTTPS application: enrollment, login, sessions, persistent sessions, the viewer relay, the lease, agent calls, redaction, agent tokens, the agent API and the MCP endpoint |
| [`controller/`](../controller) | Rust | The only Docker-socket holder: a closed set of operations on fixed templates |
| [`proxy/`](../proxy) | Rust | The browser's egress proxy, which refuses private and special destinations (private ones the administrator allows aside) |
| [`egress/`](../egress) | Rust | An upstream proxy a session may leave through, as admin, controller, and proxy all check it, and the destination rules the controller and the proxy share |
| [`locale/`](../locale) | Rust | A session's time zone and languages, as admin, controller, and launcher all check them |
| [`line/`](../line) | Rust | One bounded line from a stream, as admin and controller both read their peers' |
| [`browser/`](../browser) | Rust, config | The Chrome image: its launcher, managed policy, session-bus policy, seccomp profile |
| [`agent/`](../agent) | Rust | The Cua Driver image and its launcher |
| [`affinity/`](../affinity) | Rust | Keeps a process on as many neighboring physical cores as its CPU quota, rounded up (used by `display` and the browser launcher) |
| [`bench/`](../bench) | Rust, HTML, Python, JS | The fixture host, the fixtures, the KasmVNC baseline, the measuring runner, and results |
| [`tests/`](../tests) | Rust | End-to-end tests against the running stack, hostile Wayland clients, probes, and fuzz targets |
| [`scripts/`](../scripts) | Python, shell | The checks and the development image, the encoders' builds (SVT-AV1, libopus), the license report and SBOMs, the end-to-end runner, the pinned tool snapshot, the demo's host lists, and the installer's release pins (`pin.py`) |
| [`site/`](../site) | Svelte, TypeScript | The easi.run landing page and docs.easi.run, with their nginx configuration and release script |
| [`demo/`](../demo) | Compose, HTML | The public demo at easi.run/demo/: its own installation and the walled garden of demo pages |
| [`third_party/`](../third_party) | Rust | Patched crates (`wayland-backend`, `wtransport`), used through `[patch.crates-io]` |

## The picture path

```text
Chrome ──wl_shm──▶ display ──link frames──▶ admin ──WebSocket──▶ viewer
 (uid A)     Unix     (uid B)    Unix socket   (uid D)    HTTPS      (client/)
                                                  └──WebTransport──┘
                                                    QUIC, UDP: the media, where UDP gets through
```

### 1. Wayland in: `display/src/relay.rs`, `shm.rs`, `limits.rs`

Each Wayland client is served through a socket pair. In each event-loop turn, the relay forwards at most a bounded
number of request bytes and descriptors to Smithay. A fast client therefore cannot starve the others, and a client
that hoards descriptors is disconnected. `shm.rs` implements `wl_shm` without mapping client memory. It accepts only
pools on tmpfs or hugetlbfs and reads damaged rows with `pread` into compositor-owned memory. `limits.rs` holds every
per-socket and per-client bound and the display's descriptor limit.

### 2. Composition: `frame.rs`, `compose.rs`, `shell.rs`

A commit is composed as soon as it arrives, at most once per `DISPLAY_COMPOSE_GAP_MS`. After each composition, the
compositor sends frame callbacks and `wp_presentation` feedback, so Chrome paces itself by the advertised refresh.
That refresh follows who watches (`frame::fit_refresh`): `DISPLAY_IDLE_FPS` while nobody does, and otherwise the most
any viewer takes (its settings' `max_fps`; a recording takes 30), never above `DISPLAY_MAX_FPS`. The compositor changes
only the output's current mode, which Chrome follows while it runs, so a session nobody watches costs its browser a
fraction of the processor, and an agent's calls that wait for a frame may take longer. The replay's recorder is not a
viewer: it samples the screen at its own 5 frames a second. Each session's rates come from its start (`idle_fps`,
`max_fps`), within the installation's `ADMIN_MAX_FPS`, and its idle rate within `ADMIN_MAX_IDLE_FPS` too
(`admin/src/service.rs`, `Fps`). A session with CDP starts at those maximums where its start names no rate: a CDP client's
clicks wait on the page's frames (Playwright's thirty clicks took 1.1 s at 60 frames a second and 11.9 s at 5), and
the display cannot tell that one works.
`compose.rs` paints the damaged region of the top toplevel and its popups into an `Arc<Vec<u32>>` framebuffer.
Encoders share that framebuffer rather than copy it; when one still holds the last frame, the next frame is written
into a spare buffer. `shell.rs` keeps every browser toplevel maximized at the origin and stacked, the newest (or the one
raised) on top and focused; a page may go fullscreen (a video, F11) and back.

### 3. Per-viewer encoding: `display/src/stream/`

Every viewer connection on the stream socket gets three threads (`viewer.rs`): a reader, an encoder, and a writer.
The encoder (`encoder.rs`) receives `Snapshot`s, each a composed frame plus its damage. For each snapshot it chooses:

- **Tiles** (`tiles.rs`) for ordinary damage. The output is cut into 64x64 cells. Of a damaged cell whose pixels
  differ from what this viewer last received, only the rectangle around the changed pixels is sent. Each rectangle
  becomes its smallest lossless record: one color, a palette of up to 256 colors with
  an index per pixel, or RGB rows. The records of one message (at most 64 KiB of them before deflating) are
  raw-deflated together. One encode's tiles stop at the message that reaches what the viewer's pacing holds (16 to
  64 KiB, see below; new changes, then older tiles, can each overshoot by one message, and a video frame comes on
  top), new changes first but taking at most three quarters of it while older tiles wait; the rest stays owed (`tiles::Backlog`:
  one box per cell, served in the order owed, sent whole with the picture as it is when it goes) and goes between
  captures as the pacing allows. Each epoch's full refresh, a client's refresh request, and the refresh of the video's
  region when video ends go the same way.
- **Moves** (`tiles.rs`, `encoder.rs`) for a page that scrolls, to a viewer whose hello said it takes them. Before
  the tiles of an update are cut, the picture this viewer has is compared with the new one: eight columns of pixels
  spread over the damage vote for the vertical shift (each window of twelve pixels of the new column, for the
  distance to its nearest places in the old one; lines that look alike give echoes, of which the shortest is tried
  first), and the most likely shifts are checked row by row in each 64-pixel column of the grid. Each group of
  neighbouring columns with the same run of moved rows is one move, so a header over some columns or a scrollbar
  shortens only the columns it lies in; moves are sent only if, between them, they put about sixteen cells' worth of
  pixels right (counted on one row in four). The moves are applied to the record of what the viewer has, and the tiles are then cut as always: what a
  move left wrong (the exposed rows) still differs, and every pixel a move copies was compared, so the guess never
  decides whether the picture is right. Moves and their tiles go in one `moved` message, of up to 1 MiB of records,
  or the moves are dropped and where they would land is owed as tiles. They are used only while the viewer's whole
  picture is the recorded one: no video shows, nothing is owed (what is owed is recorded before it is sent), no
  refresh is under way, and nothing the viewer was sent was discarded on its way (the admin's simulated network
  discards media; a discarded move, or a move sent after a discarded message, leaves a wrong picture that the whole
  picture, owed at once, rights). A scroll keeps to the video's
  budget over time: its messages take at most 1.5 times what the bitrate gives the time since the last one, saved up
  to half a second, so the rows of a picture that pass now and then are paid by the rows of text around them. A
  scroll that goes as video (the viewer joined while the page scrolled, or a frame did not fit) is given the whole
  picture as tiles once it has been the frame before scrolled for six frames, when that picture takes at most half
  a second of the bitrate (or of what the connection delivers, when it held captures back for 50 ms or more in the
  last five seconds: a link slower than the video keeps the video) and
  at most once in five seconds, and goes on as moves.
- **Video** while `motion.rs` sees motion, meaning many frames changing a large share of the output within a short
  window, and the motion does not fit in tiles: each motion frame first goes as tiles, and the episode turns to video
  at the first frame whose tiles (headers included) take more than 1.5 times the video's per-frame bytes or hold more
  than 256 KiB of RGB records (content too rich for a palette, given up before deflating the rest), or when the median
  encode of a group of five lossless frames takes more than 60% of the frame interval. The codec is AV1 (`av1.rs`
  and `av1.c`, SVT-AV1's real-time preset, statically linked), from the BT.709 I420 picture of `yuv.rs`. A build with the `h264` feature adds OpenH264 (`h264.rs`); under *Auto*, an episode then
  continues in H.264 when AV1 encodes exceed 60% of the frame interval (the median of 20 encodes) or, two seconds in a
  row, the client draws under 80% of the video frames sent while at least 20 a second are. The video encoder starts with the first frame that goes as video and is released
  after 5 s without one.

  AV1 covers only where the picture moves for good (`region.rs`): the bounding box, in whole cells, of the cells in
  sustained motion, changing (compared with their last hash; damage is only a hint) with no pause over 250 ms for at
  least 500 ms and lately, at least 64 pixels on each side (while the viewer's link holds capture back, the encoder
  still hashes each new picture's damaged cells, so motion is seen at the compositor's pace); an episode's first region, before anything has moved that
  long, is the box of whatever changed in the last 500 ms. Around it, changes go as tiles, so a hover, a ticking
  counter, or a new page beside a playing video arrives exact and never moves the region, and what a lossless trial
  left unsent outside it is sent as tiles when video starts. The region grows as soon as sustained motion appears
  outside it, or at once when what changes outside it costs more as tiles than 1.5 times a video frame's bytes in two
  video frames in a row (at most 2 s apart: a video gone fullscreen), and shrinks once that has fitted in a smaller one for 10 s (what moves in a video or a game, or on a
  scrolling page, shifts from place to place), or for 1 s when what it would leave has not changed at all meanwhile
  (a page that changed around a video goes back to exact tiles soon); it moves at most once a second, since each move restarts the encoder
  with a keyframe at the new place, after lossless tiles over whatever the old region leaves (a revision below the
  keyframe's and above every old frame's). A part of the region that changed as one (a tenth of its tiles, at least
  four, within 250 ms, as when a page or a panel between two animations changes) and then stayed still for 500 ms
  gets a keyframe, since inter frames may leave traces of what it showed before there; one that stopped after
  sustained motion (a long fade) only after 3 s. The few tiles a figure crossing a video leaves behind count only once
  still for 10 s, and no repainting keyframe comes within 2 s of the last keyframe, which under constant bitrate would
  get few bits. Video ends once no pixel
  changed for 500 ms, whatever the damage says.

  The encoder's constant bitrate is spent over the frame rate it was started for, whatever the frames' timing: 30
  when the compositor gives the region at most 36 frames a second (a video at 24, 25, or 30) over a whole second and
  the video keeps up with them, else the frame-rate cap; one started for 30 goes back to the cap only from 45 frames a
  second, so a source near the threshold does not flap. A region whose rate changes restarts the encoder at the other
  rate after 2 s, at most once per 5 s. Only these two rates, so a compositor slowed by the display's own load
  moves the encoder one step at most, and a video that falls behind stays at the cap: fewer frames given more bits each
  would fall further behind. H.264 covers the whole output (browsers would read a small crop that
  states no colors as BT.601).
- **Cursor** (`cursor.rs`): a named shape, or a custom image read from the client's cursor surface.

The encoder captures a frame only while the viewer keeps up (`flight.rs`). The client acknowledges every video,
tiles, moved and cursor message as it arrives (`media-ack`, its revision; each such message has its own), and the encoder
holds back (the pointer too; the latest one wins meanwhile)
while anything it sent is unacknowledged for longer than the connection's round trip (the shortest of the last 10 s)
plus 150 ms, or while more is in flight than the connection delivers in that time (its delivery rate, measured from the
acknowledgements as BBR does, from 256 KiB to 1 MiB), and while its writer's queue holds 2 MiB. Whatever buffers lie
between the display and the person (the admin's socket, a reverse proxy, an SSH tunnel), what it adds to them is
bounded by that admission (an encode admitted may overshoot it by its own output), so the backlog there, and the delay
of the pongs and keepalives behind it, stays bounded instead of growing with every frame. What it sends is paced too: every byte (media and
custom pointer images) is charged to a bucket of 64 KiB that refills at twice the delivery rate, never slower than
25 Mbit/s, and no new turn starts while it is in debt; the pointer and the picture take each turn together, so a
pointer the person keeps moving never takes every turn.

### 4. The link: `protocol/src/frame.rs`

The admin application and the display exchange length-prefixed frames over the Unix socket. Each frame carries a
wire protocol message (`protocol/src/lib.rs`). The protocol is closed: an unknown message type, a malformed field, or a
value outside its range closes the stream. `protocol/vectors/` holds the golden encodings that the Rust code is tested
against, as is the browser's TypeScript half of the protocol (`client/src/protocol.ts`) on the messages it encodes (a
client's) and decodes (a server's).

### 5. Admin relay: `admin/src/relay.rs`

The admin application opens its own display connection for each viewer WebSocket. Display-to-viewer messages pass
through unchanged, or through the network simulator when one is set; a video, tiles or moved message the simulator loses is
reported to the display (`MediaDiscarded`), which then waits for no acknowledgement of it. Viewer-to-display messages are decoded and
checked first, and input is forwarded only from the lease holder at the current epoch.

The direct path (`admin/src/udp.rs`): with `ADMIN_UDP_URL` set, the admin serves WebTransport on its UDP port
(wtransport, on quinn with BBR). A viewer that asks (`UdpRequest`, at most once every 10 s) gets an offer over its
WebSocket: the address with a ticket, and the SHA-256 of the endpoint's certificate (self-signed, ECDSA P-256, made in
memory, valid 13 days and an hour, replaced every 6 days). The endpoint (quinn's, which the admin runs itself, giving
wtransport each connection it keeps a handle to) validates an address with a Retry first, runs at most 8 attempts at
once with at most 64 connections open, gives each attempt 5 s from its validated first packet to admission and closes
it otherwise, and admits a session only for a ticket it redeems (once, within 10 s) while that viewer is connected with
its login live, from the admin's origin; it hands the session to that viewer's relay. The relay then writes `MediaMoved` on the WebSocket after its last media message
and sends configurations, video, tiles, moves and cursors on one stream of the session, framed as on the display link, and
sound as datagrams; the client's acknowledgements and keyframe requests come back on one stream (anything else closes
the session). When the session ends, its queue fills, or its media wait 2 s for an acknowledgement, the relay writes
`MediaFallback` on the WebSocket and sends the display `PathChanged`: its flight forgets the old path, and a new
epoch, with its full refresh and the pointer, comes on the WebSocket behind the fallback.

### 6. The viewer: `client/src/`

- `viewer.ts` owns the WebSocket and the canvas.
- `udp.ts` opens the direct path's session for an offer (within 3 s, or not at all), splits its media stream into
  messages, and holds what comes over it, unacknowledged, until the WebSocket's `MediaMoved`; after `MediaFallback`
  it takes no media until the new epoch's configuration. The viewer asks for an offer as it connects and every 30 s
  while it has no session.
- `order.ts` applies the ordering rules: it discards older epochs and composites by revision, so a late video frame
  never covers newer lossless tiles.
- `decoder.ts` wraps WebCodecs: every chunk is decoded, and the decoder is reset (and a keyframe asked for) only once
  a chunk has waited in it over a second with nothing out of it meanwhile, or over two seconds whatever came out;
  `tile.ts` inflates tiles under a hard bound, and `qoi.ts` decodes custom cursor images.
- `renderer.ts` draws with WebGL2, or with Canvas 2D where WebGL2 would run on a software rasterizer. It presents at
  most once per animation frame. WebGL2 draws each video frame into the screen as it is decoded; Canvas 2D, whose
  conversion is asynchronous, queues the converted frames and drains a backlog after two.
- `audio.ts` decodes the sound with WebCodecs and schedules it on an `AudioContext`, 60 ms ahead and never more than
  300 ms; a gap in the timestamps plays on after what is scheduled, with the same decoder (the display's encoder
  goes on across it too), and a packet older than the next expected (a datagram that came twice or late) is dropped.

## The sound path

```text
Chrome ──PulseAudio──▶ pulseaudio ──FIFO, raw samples──▶ display ──Opus, audio messages──▶ admin ──▶ viewer
 (uid A)   private socket  (uid A)      Wayland volume      (uid B)
```

- `browser/launch/src/main.rs` starts PulseAudio before Chrome, as uid A, with three modules: the native protocol on a
  socket in `/home/browser/pulse` (private to the container, outside the bus volume the agent shares), a pipe sink that
  writes the mix to `/run/browser/wayland/audio` paced by the clock, and suspend on idle, which stops the samples one
  second after the last stream.
- `display/src/stream/audio.rs` creates that FIFO (`0660`, the Wayland group) before the browser's socket and opens it
  read-write, so it never sees end of file and its thread sleeps in `poll` while nothing plays. Each turn (at most
  every 10 ms) it takes at most real time's worth of whole stereo samples; a backlog over 100 ms is discarded, 64 KiB
  at most per turn, and restarts the stream. Silence sends nothing after a five-packet tail.
- `display/src/stream/opus.rs` encodes 20 ms packets (libopus, 64 kbit/s, complexity 5) once, and `audio.rs` sends
  each to every viewer that has its configuration and less than 16 KiB of sound queued. Nothing is encoded while no viewer is
  connected.

## The input path

`client/src/input.ts` and `keys.ts` map DOM events to protocol `pointer`, `wheel`, `key`, and `clipboard` messages,
and only while this connection holds the lease. The admin relay checks the lease and records typed text for
redaction (`admin/src/redact.rs`). The display checks the lease epoch again and injects the input into the focused
surface (`display/src/input.rs`).

Text the page copies goes the other way: `display/src/copy.rs` reads the browser's new clipboard selection once the
loop is idle (Smithay records it after its callback) and sends it to the holder alone, at the copy's lease epoch;
`admin/src/relay.rs` checks the lease again as it leaves (`holder_only`), and `client/src/viewer.ts` once more before it
offers it or, where the browser lets a page write the clipboard, writes it to theirs.

## The download path

```text
Chrome ─▶ /downloads ─▶ browser-launch ──socket pair, easi_files_v1──▶ display ──file-offer──▶ admin relay ──file-link──▶ viewer
 (uid A)    (private)      (uid A)  ▲        browser's Wayland socket      (uid B) ◀──file-read──    (credit)        │
                                    │                                       ──file-data, file-end──▶ │              │ GET ticket
                       proxy forwarder waits at the gate                                       download endpoint ◀─┘ (native download)
```

- `browser/launch/src/files.rs` binds `easi_files_v1` (`protocol/wayland/easi-files-v1.xml`) before Chrome
  starts, and `browser/launch/src/downloads.rs` follows every file created in `/downloads` by inode (inotify: create,
  both halves of a move, open, close-after-write). From a download's first move to `<name>.crdownload` it streams it:
  reads it in order up to its size, writes it to its end of a Unix stream socket pair, and punches the pages handed on
  out of the tmpfs. The fence (a close-after-write freezes the stream; only the move to its plain name completes it),
  the drain of queued events after every read, and the hash check of the bytes written before the first move make the
  person get exactly Chrome's final file or a failed download. Anything else is delivered only complete. Chrome's
  temporary directory is `/downloads/.tmp`, so a page it saves arrives by a rename too; a page saved as one file
  (MHTML), which Chrome writes in place into the name the portal reserved, is delivered at its close once it ends with
  its closing boundary.
- `browser/launch/src/gate.rs` holds the proxy forwarder (`forward.rs`) back while downloads being received fall
  behind (their backlog past 48 MiB lets only drained bytes through, past 96 MiB nothing) or a file not yet followed
  grows past 4 MiB, so a download of any size goes at the person's pace inside a few tens of MiB of the tmpfs.
- `display/src/files.rs` grants the global once, to a browser-socket client, accepts only a Unix stream socket (read
  only with `MSG_DONTWAIT`), gives each download to the control lease it began in, as the launcher dates it
  (`download_began`, from when its file, or the name reserved for it, came into being; a person's only once it began
  after their first key (not a modifier or lock) or button press, paste or drop in their lease, since the browser starts
  writing it only when its response begins; any other is refused), offers it only there (the lease holder, or the
  agent's files link while nobody holds control), ends it with that lease, received or not, and sends it as `file-data`
  pieces of exactly 64 KiB (the last shorter) as far as the receiver's credit (`file-read`, 4 MiB ahead) allows, through
  the viewer's writer as bulk; `file-end` follows the last piece in the same queue.
- `admin/src/relay.rs` gives the holder a single-use ticket (`file-link`) per offer, and receives the bytes itself once
  `admin/src/api.rs`'s download endpoint is fetched with it (same login, the viewer still holding control at that
  epoch, checked again before every piece); the response ends cleanly only after `file-end` with the exact size.
- `browser/launch/src/cdp.rs` reads a page's structure for `inspect_page` (`admin/src/inspect.rs`), in an isolated world,
  takes the page that shows to an address for `navigate` (`easi_files_v1` `navigate`, since its version 4: the page's
  main frame and document are followed by its lifecycle events until the document it went to has loaded, then read
  if asked), and each download's size from Chrome over the launcher's private DevTools pipe
  (descriptors 3 and 4, set up only for Chrome's spawn): it attaches to every page and frame, enables only their
  `Page` domain, and matches `Page.downloadProgress` totals to streams by name, giving none when ambiguous, nor for
  any download once one no file took was forgotten (it aged out, or made room) since that Chrome started
  (`Sizes::lookup`); a file that finished before it was announced still gives the size it was written at. The admin
  sends it as `Content-Length` and holds the last piece until `file-end`.
- `client/src/files.ts` hands each ticket to the person's browser as a native download; the page lists none of them,
  the browser's own download manager does.

## The upload path

```text
viewer ──upload-start, upload-data──▶ display ──pipe, easi_files_v1──▶ browser-launch ─▶ /uploads (private)
          ◀──upload-ack, upload-done──       ◀──stored(path)──             │
Chrome ──portal OpenFile──▶ browser-launch ──open_chooser──▶ display ──file-request──▶ viewer
         ◀──Response(uris)──                ◀──chosen, chooser_done──   ◀──file-choose──
```

- `browser/launch/src/portal.rs` owns `org.freedesktop.portal.Desktop` before Chrome starts (no replacement; the bus
  policy in `browser/session.conf` lets only the browser's uid own or call it), checks each caller's bus-attested process
  descriptor descends from the Chrome it started, answers on the caller's own request object, and lets only that
  caller close it. A save is answered at once with a free name in `/downloads`; a page's own "Save as", with its
  single-file kind (MHTML), so the whole page reaches the person in one file.
- `display/src/uploads.rs` receives the holder's uploads in order within the window, writes them into one pipe per
  upload without blocking (a loop source waits for room), acknowledges every 64 KiB, closes the pipe at exactly the
  size, and answers the chooser with the stored paths once each is stored; `display/src/drop.rs` drags placeholders of
  the person's dragged files over the page, then the stored uploads into it; `display/src/state.rs` carries a drag the
  browser starts with the pointer (Smithay's DnD grab) and `display/src/shell.rs` draws its icon above the scene,
  outside what input hits. `browser/launch/src/files.rs` stores each pipe's bytes and reports the path, and removes an
  upload when the display says so (`remove_upload`), once it is written: one that failed, one the display forgot
  without ever giving the page its path, and older ones when a newer upload needs their room, past 256 files or
  `UPLOAD_ROOM` bytes: first those a page was given in an earlier lease, then this lease's failed ones (which hold a
  slot and no bytes), then its stored ones a page was given, then its oldest not used yet; never one still arriving,
  nor one a chooser's answer or a drop names.
- `client/src/uploads.ts` sends one file at a time within the window; `client/src/viewer.ts` opens the person's file
  picker for a file request (directly while their click still counts as a gesture, else through an admin page button)
  and turns files dragged over the screen into the page's drag (`file-drag`) and files dropped on it into a drop.

## Sessions, the lease, and the agent

- `admin/src/app.rs` holds the browser sessions, their viewers, and the lease. `Session::admit` adds a viewer and, in
  the same step under the session's state lock, gives it the lease when nobody holds it, control was not left with the
  agent (`agent_last`: given back, or the agent started the session), no takeover or give-back is under way, and no
  agent is using the session (`AGENT_RECENT`, 30 s; since the holder left, `lost_at`, after a reload or a closed tab):
  `Agent::claim_if_idle` (`admin/src/agent.rs`) checks the calls placed, running and ended since then, and blocks new
  ones, under the lock calls are placed under, so a call either counts or is refused. An agent link that was lost leaves the viewer watching: opening a session never kills
  the agent.
- `admin/src/timeline.rs` keeps each session's timeline in the admin's memory while it runs (owned by its `Agent`,
  written sealed to its archive, see `replay.rs`): the agent's
  calls, recorded by the task that runs each one admitted, so a caller that disconnects keeps its record; control
  changes where the lease changes hands (`Session::admit`, take control, give back, `revoke_lost_holder`); watching
  from the relay; the agent's files and asks (`agent_files.rs`); and the window title the display sends on the agent's
  files link (`Link::PageTitle`, `display/src/shell.rs`). A stopped session's is scrubbed and kept in `App::runs`.
- `admin/src/replay.rs` records the agent's screen for the replay: one recorder task per session, connected to the
  display while the lease is the agent's for a stream made to be kept (`Link::Archive`, `display/src/stream/archive.rs`:
  the whole screen as one AV1 video, smaller than the screen and at a constant quality, at most 5 frames a second and
  only when it changed; the size and quality are the administrator's, `/api/replay-quality`), segments of about 30 s
  that each start with the configuration and the cursor and, if the screen changed, a `KeyframeRequest`, sealed per
  segment under `replays/`. Each session's archive outlasts the admin, its key sealed for a public key whose secret half
  only the password opens (`replay::Store`), and all of them stay within a share of the disk, the largest holder giving up
  its oldest stretch (`make_room`); `client/src/player.ts` draws them with the viewer's own
  order, decoder and renderer, and `client/src/ui/replay.ts` plays them (speed, skipping idle time, seeking).
  `client/src/replayer.ts` is the viewer SDK's `mountReplay`: the recorded screen alone, for a client's own player, several
  sessions' replays on one line of clock time, every read through the client's `read`.
- `admin/src/frames.rs` gives a replay as still pictures (`/api/sessions/{id}/replay/frames`), for a program that checks
  what an agent did: the screen at each instant a range and a rate name, decoded by the admin (`admin/src/av1.rs`,
  rav1d) in one pass from the last whole picture before the range, where a unit is decoded only when an instant needs
  it and no later whole picture starts over before that instant, then shrunk to at most 1280 pixels wide, the agent's
  arrow drawn where it last acted, and encoded as a JPEG; the stretches with nothing recorded are listed, and while the
  session runs what is not sealed yet is left to a later call (`available_until`, `next_at`).
- `admin/src/person.rs` holds the session tools that are not the driver's: `request_person` records the agent's request
  for a person (`State::help`, shown on the session's page and in its timeline) until a person gives control back or
  the administrator skips it (the agent is told to go on without them), and `wait_for_control` waits on `State::waits` until the agent may act again. A
  person holding control sets `State::person_acted`, which the agent's next result tells once
  (`service::PERSON_ACTED`).
- `admin/src/notify.rs` posts the administrator's webhook, signed, when a person is needed: a request for one, a file
  waiting for approval (`agent_files.rs`), saved sessions locked when an agent resumes one (`service::start`).
- `admin/src/api.rs` serves the HTTP API and the viewer WebSocket.
- `admin/src/auth.rs` handles enrollment (the first password), `admin init`, login, and cookies;
  `admin/src/second_step.rs` the optional second step at sign-in (the authenticator app over `admin/src/totp.rs`, the
  recovery codes, passkeys) and `admin reset-second-step`; `admin/src/tokens.rs` the agent tokens;
  `admin/src/passkeys.rs` agents' passkeys from the installation's passkey vault (see [`passkeys.md`](passkeys.md));
  `admin/src/local.rs` the local MCP socket and `admin mcp`, its stdio relay.
- `admin/src/service.rs` holds the session operations every way in shares: starting, describing and stopping a
  session, and one agent call with its admission, takeover blocking and redaction. The administrator's page
  (`api.rs`), the agent API (`agent_api.rs`, under `/api/agent/`) and the MCP endpoint (`mcp.rs`, at `/mcp` and on the local socket) each
  authenticate their caller as one principal (`app::Owner`) and call it; `admin/src/tools.rs` pins the driver's desktop
  tools a token may call (`tools.json`).
- To start a session, the admin asks the controller (`admin/src/controller.rs`, one JSON line per request over a Unix
  socket) to create its four containers (a fifth, its CDP relay, when it asked for CDP). `controller/src/template.rs` builds them from fixed templates, and
  `controller/src/guard.rs` re-checks each container body against the closed set immediately before creating it, and
  each exec too.
- `admin/src/profiles.rs` keeps the saved sessions (saved Chrome profiles, which the code calls profiles), and
  `admin/src/keys.rs` their keys (the KEK `admin/src/auth.rs` derives from the password when it is set, at a password login, or when the profiles are unlocked). A persistent
  session has its profile restored before Chrome starts and saved when it is stopped (the admin, sent SIGTERM, stops
every persistent session first, `service::save_before_exit`, within compose.yaml's 2-minute grace; install.sh stops
an admin of another release so before replacing it): the admin streams the archive, opened or sealed chunk by chunk, through the controller's
  `profile_restore` and `profile_save`, which run the launcher's two commands (`browser/launch/src/profile.rs`) in the
  browser container, framed as `protocol/src/profile.rs` says. A restored profile with the pages its last run had open
  (Chrome's `Sessions` files) starts Chrome with `--restore-last-session` instead of the session's URL; only that first
  launch restores, so a Chrome that closes on its own opens again at the URL.
- The agent is the Cua Driver's MCP server, serving its whole tool registry (`--legacy-mcp`: since 0.77.0 it otherwise
  packs its tools into four routers for chat clients, and the admin offers agents the registry's tools by name).
  `admin/src/agent.rs` reaches it through the controller's `agent_attach` operation: one fixed exec of `agent-mcp`, as
  the agent's user, over its standard input and output. The controller accepts no other command. Its privileged Wayland
  protocols are `display/src/wlr_toplevels.rs`, `screencopy.rs`, `virtual_keyboard.rs`, and smithay's
  `ext_foreign_toplevel_list_v1` and virtual pointer; `display/src/inject.rs` serves the `cua-inject v1` socket.
- A keyboard line of that socket (a key, a shortcut, text, from the driver or from the admin on the agent's behalf) is
  answered, and the line behind it applied, only once the browser has handled its keys (`settle` in
  `display/src/input.rs`). While a page has the keyboard, Chrome sends it every key at once and learns only from the
  page's answer that a key was left for the browser: a shortcut that moves the focus (Ctrl+L to the address bar) moves
  it then, and text that reached Chrome before that answer went to the page and was lost (measured: the first address
  typed in a browser just started was lost in about half the sessions, and always behind a page that takes 400 ms to
  answer the key). The display pings the browser's shell, whose pong says the browser read the keys and passed them
  on, then asks the launcher (`settle` of `easi_files_v1`), which has every page and frame evaluate nothing over its
  private DevTools pipe, twice in a row (`Runtime.evaluate` of `0`, with no `Runtime.enable`: nothing a page can read
  changes). A page's main thread answers the first behind the keys it was given before, having sent their answers,
  and by the time it answers the second the browser has had and handled them. A page that has just started is often
  still giving its main thread the keys when it is asked (measured: the address was still lost in 1 of 150 such
  sessions), so after a shortcut or a named key, the keys the browser may act on, each page that shows first draws a
  frame, asked for in a world of its own, where the page's scripts do not stand in for what it calls (it takes one of
  the document's frame request numbers, as an extension's script does): by the time it draws, the page has been
  given the keys (none lost in 150). That costs one frame, about 9 ms a call at 60 Hz, for those keys alone; text
  costs nothing measurable. A page's frames in other processes are asked plainly (the browser draws none for one out
  of sight), and so is every page of a session with developer tools, where a debugger told to stop at a frame request
  would stop at this one. The launcher then says `settled` (`Pages::settle` in
  `browser/launch/src/cdp.rs`). A browser that does not say so within 1.5 s (a page that hangs) is waited for no
  longer and the line is answered as it was before, and a page that still owes an earlier answer is not asked again
  until it gave it. A line takes 4.7 s at most with its text, and the 12 s more a text typed at a person's pace may
  (`display/src/pace.rs`), within the driver's own 20 s wait. Chrome offers no
  signal that follows a key exactly without the page seeing it: a key event sent over the pipe does follow it, and
  gives a page back the focus the browser just took from it (measured), so it is not used. What is used is measured,
  not proven: nothing orders a page's answer after the browser's handling of the keys by construction, so an answer
  says the keys were handled in every case measured, not in every case there can be. Keys the driver sends through its virtual keyboard (its desktop-scope tools) are the driver's to
  pace: nothing answers them
  (`agents::an_address_typed_right_after_its_shortcut_is_gone_to_however_long_the_page_takes` and
  `agents::a_page_hears_the_keys_an_agent_types_and_nothing_else` end to end).

## Process placement

On hosts with many CPUs, the kernel may move a busy thread between sockets, which costs cache locality.
`affinity::stay_on_cores()` pins `display` and the browser launcher (and therefore Chrome) to the physical core of
the CPU each starts on and, when the container's CPU quota is above one CPU, to the next cores of the same socket: the
quota rounded up. On a two-socket, 48-CPU test host, with 1 to 16 sessions encoding AV1 at once, an encoder kept on
those neighbouring cores ran 30 fps at one session and 21 at sixteen, against 25 and 19 when pinned to its whole socket
and 23 and 19 with no pinning.
