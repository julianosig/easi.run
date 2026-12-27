// The viewer SDK's replay (`mountReplay`): a session's recorded screen with the agent's arrow, and nothing around it,
// for a client that draws its own controls. Every read goes through the client's `read`, which answers what the admin's
// `GET /api/sessions/{id}/replay` (an index) and `/replay/{n}` (a segment) do: it calls no route of its own, opens no
// socket and keeps nothing once destroyed (what it read stays in memory while it is mounted, a few segments of it).
//
// Times are clock times, Unix milliseconds. The recordings it is given (runs) lie on one line of them: their stretches
// with pictures are what it shows and plays, and between them is nothing. A moment two runs both hold is the first's
// of them, in the order given.

import { probeCodecs } from './decoder.ts';
import { ReplayScreen } from './player.ts';
import { CODEC_AV1 } from './protocol.ts';
import { parseRecords, Playback, type ReplayIndex, type ReplayRecord, type Sink } from './ui/replay.ts';

/** The most a segment's answer weighs, in bytes (admin/src/replay.rs `SEGMENT_LIMIT`): a larger one is not read. */
export const REPLAY_SEGMENT_LIMIT = 8 * 1024 * 1024;

/**
 * Where the replay is: `loading` (a moment is being read), `paused`, `playing`, `ended` (it played past the last
 * stretch), `none` (the moment asked holds no picture, so it shows none) or `unavailable` (what it read could not be
 * shown, or this browser cannot decode it: it shows none, and `play` or `seek` tries again).
 */
export type ReplayState = 'loading' | 'paused' | 'playing' | 'ended' | 'none' | 'unavailable';

/** A recording: its session's id, and whether it still records (its index lengthens; it is read as any other). */
export interface ReplayRun {
  id: string;
  live: boolean;
}

/** A stretch of clock time, `[from, to)` in Unix milliseconds. */
export interface ReplayStretch {
  from: number;
  to: number;
}

export interface ReplayOptions {
  /** The recordings it shows. */
  runs: readonly ReplayRun[];
  /** Every read it makes: `segment` null for the run's index (what `GET /api/sessions/{id}/replay` answers), or a
   * segment's number (what `GET /api/sessions/{id}/replay/{n}` answers). `signal` aborts it: a seek's reads at the
   * next seek, `kept()`'s on `destroy()`. */
  read(id: string, segment: number | null, signal: AbortSignal): Promise<Response>;
  /** The moment shown, as clock time: after each seek, and a few times a second while it plays. */
  ontime?(at: number): void;
  /** Where it is now; `unavailable` comes with why. */
  onstate?(state: ReplayState, error?: Error): void;
}

export interface Replay {
  /** The stretches that hold pictures, in all the runs together: in order, joined, without their gaps. Each call reads
   * every run's index again, a few at a time: a run whose index answers 404 holds none. */
  kept(): Promise<ReplayStretch[]>;
  /** Shows the moment `at`, in the run that holds it, playing on from it if it played; a moment that holds no picture
   * shows none (`none`). Only the latest seek draws or calls back: the reads of the ones before it are aborted. */
  seek(at: number): void;
  /** Plays from the moment shown, across the stretches in order, skipping what lies between them; past the last,
   * `ended`. With nothing shown, from the first stretch after the moment last asked; ended, from the first. */
  play(): void;
  /** Stops where it is. */
  pause(): void;
  /** Aborts its reads and takes the screen away; nothing is called back after it. */
  destroy(): void;
}

/** How many indexes are read at once. */
const FEW = 4;
/** How many segments it keeps in memory, for seeking back and forth. */
const KEPT_SEGMENTS = 4;
/** How often `ontime` is called while it plays. */
const TIME_EVERY_MS = 250;

/** A run's stretches with pictures: its segments as clock time, those that follow on one from another joined. */
export function stretchesOf(index: ReplayIndex): ReplayStretch[] {
  const out: ReplayStretch[] = [];
  for (const s of index.segments) {
    const from = index.started + s.start;
    const to = index.started + s.end;
    if (to <= from) continue;
    const last = out.at(-1);
    if (last !== undefined && from <= last.to) last.to = Math.max(last.to, to);
    else out.push({ from, to });
  }
  return out;
}

/** Stretches in order, those that touch or overlap joined. */
export function joined(stretches: readonly ReplayStretch[]): ReplayStretch[] {
  const out: ReplayStretch[] = [];
  for (const s of [...stretches].sort((a, b) => a.from - b.from)) {
    const last = out.at(-1);
    if (last !== undefined && s.from <= last.to) last.to = Math.max(last.to, s.to);
    else out.push({ ...s });
  }
  return out;
}

/** A replay index as the client's `read` gave it, checked. */
function indexOf(found: unknown): ReplayIndex {
  const index = found as Partial<ReplayIndex> | null;
  const number = (n: unknown): n is number => typeof n === 'number' && Number.isFinite(n);
  if (typeof index !== 'object' || index === null || !number(index.started) || !Array.isArray(index.segments)) {
    throw new Error('the replay index read is not one');
  }
  for (const s of index.segments as unknown[]) {
    const segment = s as Partial<ReplayIndex['segments'][number]> | null;
    if (typeof segment !== 'object' || segment === null || !Number.isInteger(segment.n) || !number(segment.start) || !number(segment.end)) {
      throw new Error('the replay index read is not one');
    }
  }
  return { started: index.started, segments: index.segments, stopped: index.stopped ?? null, recording: index.recording === true };
}

/** A response's body, refused past `limit` bytes. */
async function bounded(response: Response, limit: number): Promise<Uint8Array> {
  const tooLarge = () => new Error(`a replay segment is larger than ${limit} bytes`);
  if (Number(response.headers.get('content-length')) > limit) {
    void response.body?.cancel().catch(() => {});
    throw tooLarge();
  }
  if (response.body === null) return new Uint8Array(await response.arrayBuffer());
  const reader = response.body.getReader();
  const parts: Uint8Array[] = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > limit) {
      void reader.cancel().catch(() => {});
      throw tooLarge();
    }
    parts.push(value);
  }
  const body = new Uint8Array(size);
  let at = 0;
  for (const part of parts) {
    body.set(part, at);
    at += part.byteLength;
  }
  return body;
}

/** A segment the run's index no longer lists (deleted for room, or with its replay): its moments hold nothing now. */
class Gone extends Error {}

/** What the player draws on: a replay's screen, which it can also hide (see `ReplayScreen`). */
export interface ReplaySurface extends Sink {
  hide(): void;
  destroy(): void;
}

/** Calls `tick` on every animation frame, with its time, until the stop it gives is called. */
export type Frames = (tick: (now: number) => void) => () => void;

const animationFrames: Frames = (tick) => {
  // Stopped from within a tick, no frame follows it.
  let stopped = false;
  let id = requestAnimationFrame(function step(now) {
    tick(now);
    if (!stopped) id = requestAnimationFrame(step);
  });
  return () => {
    stopped = true;
    cancelAnimationFrame(id);
  };
};

/** A run's stretch that holds a moment. */
interface Found {
  run: string;
  index: ReplayIndex;
  until: number;
}

/** The player, apart from the page: `mountReplay` gives it a screen there. */
export class Replayer implements Replay {
  /** Each run's index as last read; null once it answered 404. */
  private readonly indexes = new Map<string, ReplayIndex | null>();
  /** Each index read's number, and per run the latest applied: an older answer never replaces a newer one. */
  private indexReads = 0;
  private readonly applied = new Map<string, number>();
  /** Each seek's number (and each move on to another stretch): only the latest draws or calls back. */
  private turn = 0;
  /** The latest seek's reads, aborted by the next; the player's own, by `destroy`. */
  private reads = new AbortController();
  private readonly life = new AbortController();
  /** The seek still under way, by its number, and once it found it, the run it opens and how it was asked. */
  private going: number | null = null;
  private picked: { run: string; how: 'exact' | 'onward' } | null = null;
  /** The run it shows and its playback, and where that run's stretch ends. */
  private open: { run: string; started: number; playback: Playback } | null = null;
  private until = 0;
  private wanted: 'paused' | 'playing' = 'paused';
  private state: ReplayState | null = null;
  /** The moment last asked, or last moved on to. */
  private asked: number | null = null;
  /** Ended, the run whose last moment it still shows, and that moment. */
  private last: { run: string; at: number } | null = null;
  /** A few segments read, and whether each read is done: one still under way is the seek's that started it. */
  private readonly segments = new Map<string, { records: Promise<ReplayRecord[]>; done: boolean }>();
  /** What this seek read ahead already. */
  private readonly ahead = new Set<string>();
  private stopTicks: (() => void) | null = null;
  private lastFrame: number | null = null;
  private lastTime = -Infinity;
  private codecs: Promise<boolean> | null = null;
  private destroyed = false;

  constructor(
    private readonly options: ReplayOptions,
    private readonly screen: ReplaySurface,
    private readonly frames: Frames = animationFrames,
    private readonly decodes: () => Promise<boolean> = () =>
      probeCodecs().then(
        (probe) => (probe.codecs & CODEC_AV1) !== 0,
        () => false,
      ),
  ) {
    screen.hide();
  }

  async kept(): Promise<ReplayStretch[]> {
    if (this.destroyed) throw new Error('the replay was destroyed');
    await this.readIndexes(this.options.runs.map((r) => r.id), this.life.signal);
    if (this.destroyed) throw new Error('the replay was destroyed');
    this.refreshed();
    return joined(this.options.runs.flatMap((r) => this.stretches(r.id)));
  }

  seek(at: number): void {
    if (this.destroyed || !Number.isFinite(at)) return;
    const mine = this.next();
    // A seek under way from here: `play()` from a callback plays once it is done, rather than starting another.
    this.going = mine;
    this.asked = at;
    this.set('loading');
    if (mine === this.turn) void this.go(mine, at, 'exact');
  }

  play(): void {
    if (this.destroyed) return;
    this.wanted = 'playing';
    if (this.state === 'playing' || this.going !== null) return;
    if (this.open !== null && (this.state === 'paused' || this.state === 'loading')) return this.resume();
    // Nothing shown: on from the moment last asked (ended: from the start).
    const from = this.state === 'ended' || this.asked === null ? -Infinity : this.asked;
    const mine = this.next();
    this.going = mine;
    this.set('loading');
    if (mine === this.turn) void this.go(mine, from, 'onward');
  }

  pause(): void {
    if (this.destroyed) return;
    this.wanted = 'paused';
    // Its clock stops now: playing again counts from then, not from the last frame before the pause.
    this.stopTicks?.();
    this.stopTicks = null;
    const open = this.open;
    if (open !== null) open.playback.playing = false;
    // A seek under way ends paused.
    if (this.going !== null || (this.state !== 'playing' && this.state !== 'loading')) return;
    this.set('paused');
    if (open !== null && this.open === open) this.time(this.shown(open));
  }

  destroy(): void {
    if (this.destroyed) return;
    this.destroyed = true;
    this.turn++;
    this.reads.abort();
    this.life.abort();
    this.stopTicks?.();
    this.stopTicks = null;
    this.open?.playback.dispose();
    this.open = null;
    this.segments.clear();
    this.indexes.clear();
    this.screen.destroy();
  }

  /** The screen could not draw what it was given (a message that would not decode, a lost WebGL context). */
  broken(error: Error): void {
    if (this.destroyed) return;
    this.next();
    this.unavailable(error);
  }

  /** A new turn: the one before draws and calls back no more, its reads are aborted, and what the screen was still
   * decoding for it is dropped (the picture it shows stays until the next one is drawn, or it is hidden). */
  private next(keepScreen = false): number {
    this.turn++;
    this.last = null;
    this.reads.abort();
    this.reads = new AbortController();
    this.ahead.clear();
    // What it was still reading is aborted, and what failed may not fail now: the next seek reads them again.
    for (const [key, held] of [...this.segments]) if (!held.done) this.segments.delete(key);
    this.going = null;
    this.picked = null;
    this.open?.playback.dispose();
    this.open = null;
    // Moving on from a stretch's end, what it still decodes of it draws: ended, its last moment stays shown.
    if (!keepScreen) this.screen.reset();
    return this.turn;
  }

  /** Shows `at` (`exact`), or (`onward`) the first moment from it that holds a picture, ended if none does. */
  private async go(mine: number, at: number, how: 'exact' | 'onward'): Promise<void> {
    this.going = mine;
    const signal = this.reads.signal;
    try {
      const unread = this.options.runs.map((r) => r.id).filter((id) => !this.indexes.has(id));
      if (unread.length > 0) await this.readIndexes(unread, signal);
      if (mine !== this.turn) return;
      this.codecs ??= this.decodes();
      const decodes = await this.codecs;
      if (mine !== this.turn) return;
      // Found from here on with no wait, so an index read again meanwhile is seen (`refreshed`).
      let target = at;
      let found = this.cover(target);
      if (found === null && how === 'onward') {
        const next = this.after(at);
        if (next === null) return this.end(mine);
        target = next;
        found = this.cover(target);
      }
      if (found === null) return this.nothing(mine);
      if (!decodes) return this.unavailable(new Error('this browser decodes no AV1 video'));
      this.asked = target;
      this.picked = { run: found.run, how };
      const run = found.run;
      const playback = new Playback(found.index, (n) => this.segment(run, n), this.screen, (error) => this.failed(error));
      playback.skipIdle = false;
      this.open = { run, started: found.index.started, playback };
      this.until = found.until;
      playback.limit = found.until - found.index.started;
      await playback.seek(target - found.index.started);
      if (mine !== this.turn) return;
      if (!playback.pictured) {
        // Nothing drawn by then (its watch ended before its first picture, or that comes later): a seek shows none,
        // and playing goes on through it with nothing shown until a picture is drawn.
        if (how === 'exact' && this.wanted !== 'playing') return this.nothing(this.next());
        this.screen.hide();
      }
      // It plays on from the moment it shows, which its segment's first picture may have taken past the one asked.
      playback.time = playback.shown;
      this.going = null;
      this.time(this.shown(this.open));
      if (mine !== this.turn) return;
      if (this.wanted === 'playing') this.resume();
      else this.set('paused');
    } catch (error) {
      if (mine === this.turn) this.failed(error);
    } finally {
      if (this.going === mine) this.going = null;
    }
  }

  /** A read failed: a segment gone leaves its moments with nothing (a seek asked for one shows none, playing goes on
   * past them); anything else, and the replay is unavailable. */
  private failed(error: unknown): void {
    if (this.destroyed) return;
    if (error instanceof Gone) {
      const seeking = this.going !== null;
      const at = !seeking && this.open !== null ? this.shown(this.open) : (this.asked ?? -Infinity);
      const how = seeking ? (this.picked?.how ?? 'exact') : this.wanted === 'playing' ? 'onward' : 'exact';
      const mine = this.next();
      // What it showed may be of what is gone: nothing shows until a picture is drawn again.
      this.screen.hide();
      this.going = mine;
      this.set('loading');
      if (mine === this.turn) void this.go(mine, at, how);
      return;
    }
    this.next();
    this.unavailable(error instanceof Error ? error : new Error(String(error)));
  }

  private resume(): void {
    const open = this.open;
    if (open === null) return;
    open.playback.playing = true;
    this.set('playing');
    if (this.stopTicks === null) {
      this.lastFrame = null;
      this.stopTicks = this.frames((now) => this.tick(now));
    }
  }

  private tick(now: number): void {
    // At most a second at once: frames the browser held back (a page in the background) are not played through.
    const elapsed = this.lastFrame === null ? 0 : Math.min(now - this.lastFrame, 1_000);
    this.lastFrame = now;
    const open = this.open;
    if (this.going !== null) return;
    if (open === null || this.wanted !== 'playing' || (this.state !== 'playing' && this.state !== 'loading')) {
      this.stopTicks?.();
      this.stopTicks = null;
      return;
    }
    const playback = open.playback;
    // Not past its stretch: a run before it in the order may take the moments from there.
    playback.limit = this.until - open.started;
    try {
      playback.advance(elapsed);
    } catch (error) {
      // A message that would not draw (one out of its order).
      return this.broken(error instanceof Error ? error : new Error(String(error)));
    }
    // What it drew may have broken the screen (`broken`).
    if (this.open !== open) return;
    // Waiting for its next segment: it plays on once it is in.
    if (playback.waiting) return this.set('loading');
    this.set('playing');
    if (this.open !== open) return;
    const at = this.shown(open);
    if (at >= this.until || !playback.playing) {
      this.time(at);
      // Paused there by a callback, it stays there.
      if (this.open !== open || this.wanted !== 'playing') return;
      const mine = this.next(true);
      this.last = { run: open.run, at };
      this.going = mine;
      this.set('loading');
      if (mine === this.turn) void this.go(mine, at, 'onward');
      return;
    }
    if (now - this.lastTime >= TIME_EVERY_MS) {
      this.lastTime = now;
      this.time(at);
      if (this.open !== open) return;
    }
    const following = playback.following;
    if (following !== undefined) this.readAhead(open.run, following);
  }

  /** Played past the last stretch: it stays on its last moment. */
  private end(mine: number): void {
    if (mine !== this.turn) return;
    this.going = null;
    this.wanted = 'paused';
    this.set('ended');
  }

  /** The moment asked holds no picture: it shows none. */
  private nothing(mine: number): void {
    if (mine !== this.turn) return;
    this.going = null;
    this.screen.hide();
    this.set('none');
  }

  private unavailable(error: Error): void {
    this.going = null;
    this.wanted = 'paused';
    this.screen.hide();
    this.set('unavailable', error);
  }

  /** The moment the open run shows, as clock time, within its stretch. */
  private shown(open: { started: number; playback: Playback }): number {
    return Math.min(open.started + open.playback.shown, this.until);
  }

  private set(state: ReplayState, error?: Error): void {
    if (this.destroyed || state === this.state) return;
    this.state = state;
    this.options.onstate?.(state, error);
  }

  private time(at: number): void {
    if (!this.destroyed) this.options.ontime?.(at);
  }

  /** The indexes just read: segments no longer listed are forgotten, and a moment shown that no run holds any more
   * shows nothing. */
  private refreshed(): void {
    for (const key of [...this.segments.keys()]) {
      const [run, n] = key.split('\n') as [string, string];
      if (!this.indexes.get(run)?.segments.some((s) => s.n === Number(n))) this.segments.delete(key);
    }
    if (this.going !== null) {
      // A seek under way into a run no longer holding its moment asks again; one still holding it may end elsewhere.
      const picked = this.picked;
      if (picked === null || this.asked === null) return;
      const found = this.cover(this.asked);
      if (found?.run === picked.run) {
        this.until = found.until;
        if (this.open !== null) {
          this.open.playback.index = found.index;
          this.open.playback.limit = found.until - this.open.started;
        }
        return;
      }
      const [at, mine] = [this.asked, this.next()];
      this.going = mine;
      this.set('loading');
      if (mine === this.turn) void this.go(mine, at, picked.how);
      return;
    }
    const open = this.open;
    if (open === null) {
      // Ended on a run's last moment, which it holds no more: it shows nothing.
      const last = this.last;
      if (this.state === 'ended' && last !== null && !this.stretches(last.run).some((s) => s.from < last.at && last.at <= s.to)) {
        this.nothing(this.next());
      }
      return;
    }
    const at = this.shown(open);
    const found = this.cover(at);
    if (found?.run === open.run) {
      // Its own index, read again: it goes on from where it is (a stretch of a running session may have grown).
      open.playback.index = found.index;
      this.until = found.until;
      return;
    }
    const mine = this.next();
    if (found === null) {
      // No run holds it now: nothing of it shows, and playing goes on to what is left after it.
      this.screen.hide();
      if (this.wanted !== 'playing') return this.nothing(mine);
      this.going = mine;
      this.set('loading');
      if (mine === this.turn) void this.go(mine, at, 'onward');
      return;
    }
    // Another run holds the moment first now.
    this.going = mine;
    this.set('loading');
    if (mine === this.turn) void this.go(mine, at, 'exact');
  }

  private stretches(run: string): ReplayStretch[] {
    const index = this.indexes.get(run);
    return index ? stretchesOf(index) : [];
  }

  /** The first run, in the order given, with a stretch that holds `at`, until that stretch ends or a run before it
   * in that order holds the moments from there. */
  private cover(at: number): Found | null {
    const runs = this.options.runs;
    for (const [i, { id }] of runs.entries()) {
      const index = this.indexes.get(id);
      if (!index) continue;
      const stretch = stretchesOf(index).find((s) => s.from <= at && at < s.to);
      if (stretch === undefined) continue;
      let until = stretch.to;
      for (const before of runs.slice(0, i)) {
        for (const s of this.stretches(before.id)) if (s.from > at && s.from < until) until = s.from;
      }
      return { run: id, index, until };
    }
    return null;
  }

  /** Where the first stretch after `at` starts, if one does. */
  private after(at: number): number | null {
    let first: number | null = null;
    for (const { id } of this.options.runs) {
      for (const s of this.stretches(id)) if (s.from > at && (first === null || s.from < first)) first = s.from;
    }
    return first;
  }

  private async readIndexes(ids: readonly string[], signal: AbortSignal): Promise<void> {
    const queue = [...new Set(ids)];
    const worker = async () => {
      for (let id = queue.shift(); id !== undefined && !signal.aborted; id = queue.shift()) await this.readIndex(id, signal);
    };
    await Promise.all(Array.from({ length: Math.min(FEW, queue.length) }, worker));
  }

  /** Reads a run's index; null once it answers 404. */
  private async readIndex(id: string, signal: AbortSignal): Promise<ReplayIndex | null> {
    const number = ++this.indexReads;
    const response = await this.options.read(id, null, signal);
    let index: ReplayIndex | null = null;
    if (response.status !== 404) {
      if (!response.ok) throw new Error(`the replay index of ${id} answered HTTP ${response.status}`);
      index = indexOf(await response.json());
    }
    if (this.destroyed) return null;
    if ((this.applied.get(id) ?? 0) < number) {
      this.applied.set(id, number);
      this.indexes.set(id, index);
    }
    return this.indexes.get(id) ?? null;
  }

  /** A segment's records: from memory, or read. */
  private segment(run: string, n: number): Promise<ReplayRecord[]> {
    const key = `${run}\n${n}`;
    const held = this.segments.get(key);
    if (held !== undefined) {
      this.segments.delete(key);
      this.segments.set(key, held);
      return held.records;
    }
    // A read that failed stays until the next seek, so playing reaching what was read ahead fails once, not again.
    const read = { records: this.readSegment(run, n, this.reads.signal), done: false };
    this.segments.set(key, read);
    read.records.then(
      () => (read.done = true),
      () => {},
    );
    while (this.segments.size > KEPT_SEGMENTS) this.segments.delete(this.segments.keys().next().value!);
    return read.records;
  }

  /** Reads the segment playing goes on into, once per seek, so it is in before it is due. */
  private readAhead(run: string, n: number): void {
    const key = `${run}\n${n}`;
    if (this.ahead.has(key)) return;
    this.ahead.add(key);
    // Gone, its index was read again: what it shows may be gone too.
    const mine = this.turn;
    this.segment(run, n).catch((error: unknown) => {
      if (error instanceof Gone && mine === this.turn) this.refreshed();
    });
  }

  /** A 404 may mean the segment was deleted: the run's index is read again, once, and a segment it still lists is read
   * once more. */
  private async readSegment(run: string, n: number, signal: AbortSignal): Promise<ReplayRecord[]> {
    let response = await this.options.read(run, n, signal);
    if (response.status === 404) {
      const index = await this.readIndex(run, signal);
      if (index === null || !index.segments.some((s) => s.n === n)) throw new Gone(`segment ${n} of ${run} is gone`);
      response = await this.options.read(run, n, signal);
    }
    if (!response.ok) throw new Error(`segment ${n} of the replay of ${run} answered HTTP ${response.status}`);
    return parseRecords(await bounded(response, REPLAY_SEGMENT_LIMIT));
  }
}

/**
 * Draws the replay of `options.runs` into `container`: the recorded screen alone, as large as fits it with its
 * proportions (a container with no height of its own takes the one its width gives), with the agent's arrow and no
 * label. It adds no control, text or style of its own to the page, and listens to no key or pointer: the controls are
 * the client's, through what it returns.
 */
export function mountReplay(container: HTMLElement, options: ReplayOptions): Replay {
  const frame = document.createElement('div');
  frame.style.cssText = 'position:relative;width:100%;height:100%;overflow:hidden';
  container.append(frame);
  let player: Replayer | null = null;
  const screen = new ReplayScreen(frame, null, (error) => player?.broken(error), false);
  const canvas = screen.canvas;
  const fit = () => {
    const { width, height } = canvas;
    if (width === 0 || height === 0) return;
    frame.style.aspectRatio = `${width} / ${height}`;
    const scale = Math.min(frame.clientWidth / width, frame.clientHeight / height);
    const [w, h] = [width * scale, height * scale];
    canvas.style.cssText = `position:absolute;left:${(frame.clientWidth - w) / 2}px;top:${(frame.clientHeight - h) / 2}px;width:${w}px;height:${h}px;visibility:${canvas.style.visibility}`;
    // Moved without changing size (a box grown on the side the picture does not fill), the arrow goes with it.
    screen.layout();
  };
  screen.onsize = fit;
  const resized = new ResizeObserver(fit);
  resized.observe(frame);
  player = new Replayer(options, {
    reset: () => screen.reset(),
    message: (bytes) => screen.message(bytes),
    pointer: (x, y) => screen.pointer(x, y),
    place: (x, y) => screen.place(x, y),
    hide: () => screen.hide(),
    destroy: () => {
      resized.disconnect();
      screen.destroy();
      frame.remove();
    },
  });
  return player;
}
