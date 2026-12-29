# Benchmark

How easi.run is measured against KasmVNC, and what the measurements show. The targets are in
[design §8](design.md#8-acceptance-the-benchmark-against-kasmvnc). [Agent page reads](#agent-page-reads), at the end,
measured how fast the agent's driver read a page, up to Cua Driver 0.77.0.

## Method

**Fairness.**

- One host and the same browser in both systems: Google Chrome (the version is in each result's machine line, in `summary.md` and `summary.json`) with the
  browser launcher's flags, plus window geometry for KasmVNC's X server, in kiosk mode on both, so the page alone fills
  the screen (easi.run's benchmark sessions ask for kiosk mode, which only the bench profile grants; its everyday
  window has Chrome's tab strip and toolbar).
- A 1280x800 output.
- The same total CPU for the screen path in a lane (`--lanes N`, N of 1 or more, as every published result uses).
  easi.run gets `browser` 1 CPU (the bench profile sets it; the default is 2, see [Browser limits](#browser-limits))
  and `display` 1 CPU (2 outside a lane, as in every session: the second for a recording's encoder beside the live
  stream), each a quota per 10 ms period; KasmVNC gets one container with 2 CPUs, a quota per Docker's default 100 ms
  period.
- The fixtures come over HTTPS through each system's own proxy.
- Each run is measured for its full window after a 5-second warm-up.

**Clients.** Both systems are measured the same way, from the canvas a person sees, in Playwright's Chromium:

- **Presented frames:** distinct time stamps decoded from the drawn frames. Each fixture draws its time into a strip
  in its top-left corner.
- **Capture-to-draw:** the client's clock minus the drawn stamp. Both ends share the host clock, so the offset is zero
  and the bound is the stamp's 1 ms resolution.
- **Input-to-draw:** from a key press to the typing fixture's square flipping in a drawn frame.
- **Quality:** SSIM of frames captured every 1.5 s against each fixture's exact reference frame. Capture starts with
  the warm-up and stops at 30 frames, so it covers about the first 40 s of a 60 s window.
- **CPU:** each container's cgroup usage over the exact measurement window.

The client is Playwright 1.61.1's Chromium (149). With 1.65.0's (Chromium 158) the headless client decodes easi.run's
AV1 in some 880 ms a frame where 149 takes 2.3 ms, so a headless run then measures that client: one run each on
2026-11-15 gave `scroll` 3.5 fps against 56 and `video` 11.6 against 45, with the headed client and KasmVNC's as
before, and three ways of starting it headless changed nothing. The cause in Chromium 158 is not known.

KasmVNC uses its own web client, with its dynamic quality set to 7–9 and a 60 fps target. easi.run's sessions are
started at 60 frames a second too (`idle_fps` and `max_fps` 60), not at the rates a session takes when its start says
none (5 while nobody watches, 30 for a person watching).

**Fixtures.** They are served by a host that exists only in the `bench` profile:

| Fixture | What it measures |
|---|---|
| `article` | a static article: traffic after the last damage |
| `scroll` | smooth scrolling through a long page |
| `transform` | full-motion composited animation, which Chrome sustains at 60 fps on one CPU |
| `animation` | a full-screen repaint every frame (stress, no target: Chrome alone reaches about 30 fps on one CPU) |
| `video` | a 1080p video |
| `text-scroll` | text and figures scrolling, with exact reference frames: motion bitrate and quality |
| `quality` | flat blocks that all change every frame (stress, no target: 4:2:0 chroma caps a video codec's SSIM below 0.97) |
| `typing` | keys typed under control: input-to-draw |

**Lanes.** Runs can be measured several at a time, each in its own CPU lane (`bench/runner/lanes.py`). A lane owns
whole physical cores, both SMT siblings, on one NUMA node:

- one core for the browser, one for the display (KasmVNC gets both);
- two more cores for the measuring client;
- the session's memory on the same node.

The controller applies the placement when it creates the session, and the first two cores of each node stay with the
host. Within each block (one fixture and repetition), the systems are shuffled across lanes so contention falls on
all of them alike, and SSIM is computed after the last measurement. Each run records the host's load and its lane's
CPU frequency at the start and end of its window (`host` in the raw runs).

A lane count is trusted only after a calibration: the same runs measured one lane at a time and N lanes at once
must agree on every metric within the repetitions' own spread. The calibration on 2026-10-19 used every fixture and
system, headless, 2 x 20 s each, and compared each median with the one-lane run:

| Lanes | presented fps | capture-to-draw p50 | capture-to-draw p95 | screen-path CPU |
|---|---|---|---|---|
| 3 | -0.4% (abs 1.1%) | +2.7% (abs 3.4%) | +1.1% (abs 2.1%) | +0.7% (abs 1.1%) |
| 6 | -0.3% (abs 2.7%) | +6.3% (abs 7.1%) | +6.7% (abs 7.0%) | +7.7% (abs 7.7%) |

The values are the median difference and, in parentheses, the median absolute difference. Two repetitions of the
same run differed by 2% at the median and by up to 29%. Three lanes stay within that spread; six lanes shift latency
and CPU one way on nearly every fixture, which is contention rather than noise. Published results use three lanes.

**Phase noise.** The page's frames and the client's animation frames come from two independent 60 Hz clocks. Each run
therefore waits a different share of a frame for the client's next animation frame, and a run's capture-to-draw
median can move by up to about 15 ms from one run to the next. Medians over a fixture's completed runs (five per
system, fewer where a run failed) are what the targets compare.

## Running it

```sh
export DOCKER_GID=$(stat -c %g /var/run/docker.sock) BENCH_LANES="$(python3 bench/runner/lanes.py 3)"
docker compose -p easi-run-bench -f compose.yaml -f compose.bench.yaml up -d --build
docker build -t easi-run/tools:dev bench/tools        # ffmpeg, for SSIM
docker run --rm -u $(id -u) -e HOME=/tmp -v $PWD/bench/runner:/w -w /w \
    mcr.microsoft.com/playwright:v1.61.1-noble@sha256:5b8f294aff9041b7191c34a4bab3ac270157a28774d4b0660e9743297b697e48 npm ci
ADMIN_PASSWORD=... python3 bench/runner/run.py --out bench/results/<date> --lanes 3
```

This starts the bench stack, an installation of its own beside any installed easi.run; its admin's address and
password (`ADMIN_PASSWORD`) are in [CONTRIBUTING](../CONTRIBUTING.md).
`run.py --help` lists the options. `--lanes 0` measures one run at a time, without placement.

## Results

Measured on 2026-10-21 on an Intel Xeon Platinum 8160 host (2 sockets, 96 logical CPUs, no GPU), shared with other
workloads (load average 10 at the median of the run windows, 21 at most), under Debian 13 (Linux 6.12) and Docker 29.9.
The client was Playwright 1.61.1's Chromium, headless and headed under Xvfb without a GPU. There were 5 headless and
5 headed runs of 60 s per system and fixture, in three lanes; two runs in 160 failed to load the benchmark page
(`net::ERR_NETWORK_CHANGED`) and are excluded. Raw runs, with every latency sample, are in
[`bench/results/2026-10-21/`](../bench/results/2026-10-21/). easi.run ran the images published then, which encode
motion only in AV1 and sent a page that scrolls as video: since the release of 2026-11-15 one goes as moves of the
picture ([design §3.3](design.md#33-encoding-hybrid-damage-aware-ordered)), which these tables do not show (`scroll`
then takes about 0.4 Mbit/s at the same frames a second, in single runs of that day).

easi.run's browser container carries the browser's sound. easi.run's containers' CPU quota is measured over 10 ms
periods, and its video covers only the part of the screen that moves (see [what was tried](#what-limits-capture-to-draw)).

### Targets

Medians of the headless runs that completed (five per fixture, four on `transform`) unless noted.

| Metric | Target | easi.run | KasmVNC | Verdict |
|---|---|---|---|---|
| Full-motion presented fps (`transform`) | ≥ 55 and ≥ KasmVNC | 37.7 (headed 42.4) | 24.4 | **fail** at 55; pass against KasmVNC |
| Smooth scroll presented fps (`scroll`) | ≥ 55 | 54.9 (headed 55.3) | 24.4 | **fail** by 0.1 headless; pass headed |
| Motion bitrate at equal or better SSIM (`text-scroll`) | ≤ 1/3 of KasmVNC | 1,862 kbit/s, SSIM 0.990 | 16,433 kbit/s, SSIM 0.977 | pass (11%) |
| Static page media traffic (`article`) | 0 B/s after the last damage | 0 | 0 | pass |
| Static text | bit-exact | lossless records of compositor pixels | — | pass (`each_rectangle_takes_its_smallest_record_and_round_trips`) |
| Capture-to-draw, `scroll` | p50 ≤ 50 ms, p95 ≤ 100 ms | 47 / 65 | 83 / 100 | pass |
| Capture-to-draw, `text-scroll` | p50 ≤ 50 ms, p95 ≤ 100 ms | 43 / 60 | 83 / 87 | pass |
| Capture-to-draw, `video` | p50 ≤ 50 ms, p95 ≤ 100 ms | 63 / 100 | 83 / 108 | **fail** at p50 |
| Capture-to-draw, `transform` | p50 ≤ 50 ms, p95 ≤ 100 ms | 68 / 114 | 100 / 116 | **fail** |
| Input-to-draw (`typing`) | p50 ≤ 60 ms, p95 ≤ 120 ms | 28 / 37 | 69 / 82 | pass |
| `display` memory | ≤ 256 MiB | peak 75 MiB (the highest of any run) | — | pass |
| `display` image size | reported | 105 MB (the build of 2026-10-24) | | |

### Every fixture (headless medians)

CPU and memory cover the whole screen path: `browser` and `display` for easi.run, the one container for KasmVNC.
Memory is the median over the runs of the containers' summed peaks.

| Fixture | System | fps | kbit/s | Capture-to-draw p50/p95 ms | CPU | fps per CPU | Memory MiB | SSIM |
|---|---|---|---|---|---|---|---|---|
| scroll | easi.run | 54.9 | 1,751 | 47 / 65 | 1.03 | 52.8 | 325 | |
| scroll | KasmVNC | 24.4 | 12,441 | 83 / 100 | 0.90 | 26.8 | 271 | |
| transform | easi.run | 37.7 | 1,957 | 68 / 114 | 1.56 | 24.2 | 330 | |
| transform | KasmVNC | 24.4 | 25,425 | 100 / 116 | 1.47 | 16.5 | 277 | |
| video (1080p) | easi.run | 36.2 | 2,068 | 63 / 100 | 1.51 | 23.8 | 376 | |
| video (1080p) | KasmVNC | 24.4 | 18,130 | 83 / 108 | 1.77 | 13.8 | 317 | |
| text-scroll | easi.run | 55.2 | 1,862 | 43 / 60 | 1.08 | 50.7 | 363 | 0.990 |
| text-scroll | KasmVNC | 24.3 | 16,433 | 83 / 87 | 1.13 | 21.5 | 306 | 0.977 |
| animation (stress) | easi.run | 25.5 | 2,186 | 78 / 152 | 1.80 | 14.2 | 331 | |
| animation (stress) | KasmVNC | 18.5 | 5,202 | 132 / 333 | 1.90 | 9.7 | 300 | |
| quality (stress) | easi.run | 53.5 | 1,564 | 40 / 54 | 0.92 | 57.8 | 319 | 1.000 |
| quality (stress) | KasmVNC | 24.3 | 1,740 | 67 / 84 | 0.82 | 29.3 | 312 | 0.993 |
| article | easi.run | – | 0 | – | 0.01 | – | 259 | |
| article | KasmVNC | – | 0 | – | 0.01 | – | 247 | |
| typing | easi.run | – | 128 | input 28 / 37 | 0.12 | – | 257 | |
| typing | KasmVNC | – | 142 | input 69 / 82 | 0.13 | – | 240 | |

On every motion fixture easi.run presents more frames, sends fewer bits, and draws sooner; on the two fixtures
with reference frames, its SSIM is higher too. KasmVNC uses less memory on every fixture, and less CPU on `scroll`,
`transform`, and `quality`, where it presents less than half, two thirds, and less than half the frames:

- **Memory.** A motion episode starts the SVT-AV1 encoder, whose state takes about 34 MiB in steady state and 43 MiB at
  its peak, and keeps it until the episode ends. KasmVNC encodes stateless JPEG and WebP rectangles. The gap is 31–59 MiB
  of the screen path's 271–376 MiB in video motion, 7 MiB on `quality`, which stays lossless. On a static or typed page
  it is 12–17 MiB: the display process (16 MiB on `article`) and the browser's sound server (about 7 MiB) run beside
  the same Chrome as KasmVNC's.
- **CPU.** Each extra frame costs encoding. Per presented frame, easi.run uses less CPU on every motion fixture (fps
  per CPU above).

KasmVNC's headed client leaves large regions of its canvas unpainted on this GPU-less host, so its headed SSIM
(0.23–0.29) is not a quality measurement. The comparison uses the headless runs, where both clients draw correctly.

### Browser limits

The browser's CPU and memory limits are configurable (`BROWSER_CPUS`, `BROWSER_MEMORY_MIB` in the compose environment).
A larger quota also gets the cores to run on (see the architecture's affinity note). The defaults come from a sweep on
2026-10-20: headless, 2 runs of 20 s per point, outside lanes. Presented fps, except YouTube, where it is the client's
draws per second of an embedded 1080p60 video (the page has no stamp); CPU is the whole screen path's on `animation`:

| Browser CPUs | Display CPUs (encoder threads) | `animation` | `scroll` | `transform` | `video` | YouTube | CPU on `animation` |
|---|---|---|---|---|---|---|---|
| 1 | 1 (1) | 27.0 | 56.9 | 39.6 | 41.9 | 36.4 | 1.71 |
| 1.5 | 1 (1) | 28.3 | 57.2 | 38.7 | 40.2 | 35.0 | 2.03 |
| 2 | 1 (1) | 32.2 | 57.2 | 40.1 | 40.9 | 35.4 | 2.38 |
| 3 | 1 (1) | 35.0 | 56.4 | 39.5 | 40.8 | 34.5 | 3.04 |
| 1.5 | 2 (2) | 29.7 | 55.0 | 44.4 | 42.6 | 37.0 | 2.47 |
| 1.5 | 3 (3) | 28.1 | 57.6 | 42.5 | 42.0 | 36.9 | 2.67 |

Only the full-screen repaint follows the browser's CPUs. Going to 2 CPUs is the step with the largest marginal gain
(3.9 fps for 0.35 CPU more over 1.5; 3 CPUs add 2.8 fps for 0.66 CPU more), though 1 CPU still delivers the most fps per
CPU consumed (15.8 against 13.5). A second encoder thread on a second display core lifts `transform`
by 15% (38.7 to 44.4 fps) and YouTube by 6% (35.0 to 37.0) over the same 1.5 browser CPUs, but costs 0.44 CPU more on
`animation` and about 20 MiB in every motion episode, so a live stream keeps one encoder thread.
Neither side's CPU moves `scroll`, `video`, or YouTube, whose rates are set elsewhere in the pipeline.
Memory is a ceiling: a YouTube video takes about 270 MiB of the browser's 2 GiB.

### What limits capture-to-draw

The time from the page drawing a frame to the client drawing it splits into four stages. The stages come from the
client's statistics, and the Chrome part is the remainder:

| Stage | Typical |
|---|---|
| Chrome, from the page's frame to the compositor's composition | 19–27 ms, one frame more (34–38 ms) in two `transform` runs; 35–39 ms on `animation` |
| Encoding | 7–9 ms (`scroll`, `text-scroll`, `video`), 11–16 ms (`animation`, `transform`) |
| Encoder pacing, relay, and network to the client | 4–7 ms (`scroll`, `text-scroll`), 8–12 ms (`video`, `animation`, `transform`) |
| Client: decode, conversion, and the wait for its next animation frame | 10–12 ms (`scroll`, `text-scroll`), 16–20 ms (`animation`, `transform`), 20–22 ms (`video`) |

Each range spans the completed runs of 2026-10-21, headless and headed; a run's Chrome part is its capture-to-draw
median minus its median from composition to the client's draw.

- **Chrome's pipeline.** In the bench profile Chrome has one CPU and no GPU. Each session settles at a pipeline
  depth that holds for the whole session: 19–27 ms from the page's frame to composition in most sessions (36 of the
  38 completed runs off `animation` on 2026-10-21), one frame more (34–38 ms) in the rest. Anything that makes
  Chrome's frame timing more regular raises presented fps to about 60 but makes the deeper sessions more common.
- **The display's one CPU in a lane.** On `transform` and `video`, the medians above 50 ms come mostly after
  composition: AV1 encoding, encoder pacing and relay, and the client's decode take 14–21 ms more than on `scroll`
  (headless). A second display CPU with a second encoder thread lifts `transform` ([browser limits](#browser-limits)).
- **What was tried and measured.**

  | Change | Effect |
  |---|---|
  | `TCP_NODELAY` on viewer connections | p95 −8% to −21%; kept |
  | Chromium's `WaylandExternalBeginFrameSource` | fps up to about 60, but `transform` latency +12 ms (one more frame in Chromium's pipeline) over five 60 s runs; reverted |
  | `--disable-gpu-vsync` | no effect |
  | `--disable-frame-rate-limit` | fps −22% to −49% |
  | A wider encode slack | within noise |
  | Frame callbacks delayed, or held to a fixed 60 Hz tick of any phase | worse: the tick added about 20 ms |
  | Drawing video frames on arrival rather than at the animation frame | worse |
  | With the `h264` feature, Auto leaving AV1 when the client presents under 80% of the frames | `video` 42 → 52 fps, p50 58 → 52 ms; kept |
  | Presentation times on a steady 60 Hz grid | fps about 60, but deeper sessions more common; part of the gain came from the client sharing the host's clock, which a remote viewer would not; rejected |
  | Holding frame callbacks one interval every 5 s | worse: some sessions went two frames deeper |
  | Two encoder threads on the display's SMT pair | encode slower (7.6–11 ms) and arrival 3 ms later |
  | SVT-AV1 screen-content detection instead of forced on | no encode gain, text SSIM 0.989 → 0.984 |
  | SVT-AV1 preset 13; OpenH264 without adaptive quantization and background detection | no encode gain (8.9 → 9.9 ms, 9.0 → 9.5 ms on `transform`) |
  | Other encoders, on one CPU over 120 frames of `text-scroll` and `quality` at 2.5 Mbit/s (FFmpeg) | libaom realtime (speed 10/11) 10.7–23 ms per frame and about 55 MiB; libvpx VP9 realtime 12–25 ms and about 100 MiB (4:4:4: 17–22 ms, 140 MiB); none reached SVT-AV1's 6.5–10 ms and 35–44 MiB or its SSIM; SVT-AV1 kept |
  | Per-rectangle records (solid, palette of up to 256 colors, RGB) in one deflate stream per message, instead of deflated RGB per tile | `quality` lossless at 53 fps and 1.6 Mbit/s (SSIM 1.000, against 0.943 in AV1 before); kept |
  | Merging neighboring changed rectangles before encoding | merged rectangles fell out of the palette: 20 KB per `quality` frame against 1.6 KB unmerged; removed |
  | Motion tried lossless first, moving to AV1 when the records exceed 1.5 frame budgets or their median encode 60% of the frame interval | flat content stays exact in motion; rich content still reaches AV1 within the episode's first frames; kept |
  | AV1 over the bounding box, in whole tiles, of the tiles whose pixels changed in the last 500 ms, lossless tiles around it | no traces of an earlier picture around a playing video; kept |
  | Finding changed tiles by hashing each damaged tile instead of comparing and copying the frame; the video region read in place | encode 16.8 → 13.8 ms on `transform` and 9.5 → 7.9 ms on `video` (medians of each benchmark's 9–10 completed runs, against the same benchmark before the change), `transform` 38.1 → 39.1 fps, display memory 4–8 MiB less; kept |
  | Containers' CPU quota per 10 ms period instead of Docker's 100 ms | a page that keeps the browser's CPU busy no longer pauses the container for up to 80 ms of each period, which broke its sound; `video` 42.0 → 38.8 fps (headed, 3 x 30 s); kept for the sound |

  For frame latency alone, CFS throttling was measured and ruled out (one throttled period in 101, at 100 ms periods).

## Agent page reads

Up to Cua Driver 0.77.0, which the measurements below are of. Since 0.88 the driver reads a page as the browser's
accessibility tree, in 0.1 to 0.25 s on the pages the end-to-end tests read ([agent
compatibility](agent-compatibility.md#the-devtools-finding)), and the `semantic_v2` read and the patch measured here
are gone; so is the runner, `bench/runner/agent_read.py` (in this repository's history before the move to 0.88.2).

What the agent's page read (`get_browser_state` with `snapshot_format: "semantic_v2"`, the read through Chrome's
debugging endpoint that a session with Developer tools opens, on the administrator's route) takes on a dense page, with
the driver the agent image carries (Cua Driver 0.77.0 built with the patches in [`scripts/patches`](../scripts/patches),
`cua-driver-occlusion.patch` the one that changed this read) and with that version's release binary, unchanged. The runner opened a session with Developer
tools on [`bench/fixtures/feed.html`](../bench/fixtures/feed.html), a social feed of `n` posts (an avatar, names and a
handle as links, text with a link and a mention, four action buttons with counts) under a fixed header and beside a
fixed navigation, nested as a framework's components nest a feed (the timeline 24 elements deep, each post 8 more;
x.com's is about 30). It reads the page through the admin, as an agent does, then runs each driver beside the session's
agent, in a container with the agent's image, user, groups, mounts, environment, browser namespaces and CPU (0.5),
memory and process limits (its runtime directory is that container's `/tmp`, a tmpfs, where the agent's wrapper makes a
private `/tmp/runtime` in its own), the two drivers in turns. A read counts only as a semantic snapshot that succeeded
and goes on (a continuation) or holds the whole page. What is timed is a read as an agent first asks it, the page's
first piece; in each turn the driver also reads the whole page, its first piece and every continuation to the last,
which must say the page is complete, and that is timed apart. The two drivers' first pieces and whole pages, once their
own identifiers (the tab's, the target's, the read's number in its refs and summary) are taken out, must be the same,
and the sessions' agent image must carry the driver the root Dockerfile pins.

Measured on 2026-12-19 on the host above, 4 turns of 3 timed reads for each driver and page, with Cua Driver 0.77.0
([`bench/results/2026-12-19-agent-read/`](../bench/results/2026-12-19-agent-read/)); a build ran on the host during
part of it, which the release's p95 at 200 posts shows:

| Posts | Elements | First piece: release, median (p95) | Patched | Through the admin | Speedup | Whole page: release, patched | Whole page |
|---|---|---|---|---|---|---|---|
| 50 | 1,162 | 4.40 s (4.69 s) | 0.27 s (0.31 s) | 0.31 s | 16.2x | 4.58 s, 0.41 s (11.2x) | the same (4 pieces) |
| 100 | 2,312 | 8.83 s (8.87 s) | 0.54 s (0.58 s) | 0.54 s | 16.5x | 9.16 s, 0.98 s (9.3x) | the same (8 pieces) |
| 200 | 4,612 | 19.14 s (24.38 s) | 1.31 s (2.05 s) | 1.23 s | 14.6x | 20.48 s, 2.73 s (7.5x) | the same (16 pieces) |
| 400 | 9,212 | 36.50 s (42.78 s) | 2.50 s (2.98 s) | 2.39 s | 14.6x | 41.05 s, 6.91 s (5.9x) | the same (31 pieces) |

The same run on 2026-12-08, with Cua Driver 0.73.4
([`bench/results/2026-12-08-agent-read/`](../bench/results/2026-12-08-agent-read/)), measured the release's medians 1 to
7% higher and the patched driver's 2 to 10% higher, so the speedup stayed (14.5x to 15.6x).
The same run on 2026-11-25, with Cua Driver 0.62.1
([`bench/results/2026-11-25-agent-read/`](../bench/results/2026-11-25-agent-read/)), measured the release's and the patched driver's
medians 5 to 13% lower, alike, so the speedup stayed (the reads through the admin within 8%, either way), and the one on 2026-11-21, with 0.56.9 and the
occlusion patch alone ([`bench/results/2026-11-21-agent-read/`](../bench/results/2026-11-21-agent-read/)), each within 8%
of 0.62.1's.

- **Where the time went.** The release marks an element covered (`page_occluded`) by testing it against every box of
  the page's layout, walking the DOM up from both before any cheap test: on this page about 93% of a first read. The patch
  takes once the few boxes that can cover anything and walks the DOM only for one that covers the element. What is
  left grows with the page as the read's other work does; each continuation then costs both drivers alike (about
  0.14 s), so the whole page gains less the more pieces it has.
- **On live pages.** With 0.56.9, at the same CPU, the session's agent read x.com's notifications in 18–23 s with the
  release and 0.40–0.47 s with the patched driver, and a post in 6.2–7.3 s against 0.17–0.19 s, answers of the same
  size (those pages are a person's own, so the runs are not kept here). Before the patch, an agent client whose own
  deadline for a call was 30 s often reached it on such pages (the admin itself allows a running read far longer), and
  more than one CPU did not help: the read runs on one core.
- **What compares.** The two are binaries of the same source and dependencies, one built by Cua's release (on
  Debian 11), one here (on the root Dockerfile's `rust` image); the patches are the only change to the source, and the
  occlusion patch the only one that changes this read's work (the active-tab one only says which tab a window shows
  when the titles cannot, and the text-field one changes the desktop tools' reads). Each element's visibility is the
  same, as these whole pages are; outline lines that share a document order, which have no set order in the release
  either, may come in another.
