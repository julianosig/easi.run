import assert from 'node:assert/strict';
import { test } from 'node:test';
import { joined, Replayer, REPLAY_SEGMENT_LIMIT, type ReplayState, stretchesOf } from '../src/replayer.ts';
import { Kind, type ReplayIndex } from '../src/ui/replay.ts';

/** Records as the admin writes them (admin/src/replay.rs, `Builder::push`). */
function records(...list: [number, number, number[]][]): Uint8Array<ArrayBuffer> {
  const out: number[] = [];
  for (const [t, kind, bytes] of list) {
    out.push((t >>> 24) & 255, (t >>> 16) & 255, (t >>> 8) & 255, t & 255, kind);
    const n = bytes.length;
    out.push((n >>> 24) & 255, (n >>> 16) & 255, (n >>> 8) & 255, n & 255, ...bytes);
  }
  return new Uint8Array(out);
}

/** A video keyframe (its first byte and its flag at byte 21, as `protocol` has them), numbered by its second byte. */
const picture = (n: number): number[] => [3, n, ...new Array<number>(19).fill(0), 1];
const START = 1_700_000_000_000;

interface Run {
  index: ReplayIndex | null;
  segments: Record<number, Uint8Array<ArrayBuffer>>;
}

/** Recordings to replay: one with a gap, another later, and one whose replay is gone. */
function recordings(): { a: Run; b: Run; gone: Run } {
  return {
    a: {
      index: {
        started: START,
        segments: [
          { n: 0, start: 0, end: 10_000, size: 1, starts: 'watch' },
          { n: 1, start: 10_000, end: 20_000, size: 1, starts: 'refresh' },
          { n: 2, start: 60_000, end: 70_000, size: 1, starts: 'watch' },
        ],
        stopped: null,
        recording: false,
      },
      segments: {
        0: records([0, Kind.Message, [1]], [800, Kind.Message, picture(0)], [900, Kind.Place, [0, 5, 0, 6]], [5_000, Kind.Message, picture(1)]),
        1: records([10_000, Kind.Message, picture(2)], [15_000, Kind.Message, picture(3)]),
        2: records([60_000, Kind.Message, picture(4)], [65_000, Kind.Pointer, [0, 7, 0, 8]]),
      },
    },
    b: {
      index: { started: START + 100_000, segments: [{ n: 0, start: 0, end: 5_000, size: 1, starts: 'watch' }], stopped: null, recording: true },
      segments: { 0: records([0, Kind.Message, picture(5)]) },
    },
    gone: { index: null, segments: {} },
  };
}

/** The admin, as the client's `read` reaches it: what was read, how many at once, and reads that wait to be let go. */
function admin(runs: Record<string, Run>) {
  const log: string[] = [];
  const held = new Map<string, Promise<void>>();
  const signals: AbortSignal[] = [];
  let reading = 0;
  let most = 0;
  const read = async (id: string, segment: number | null, signal: AbortSignal): Promise<Response> => {
    const key = `${id}/${segment ?? 'index'}`;
    log.push(key);
    signals.push(signal);
    reading++;
    most = Math.max(most, reading);
    try {
      await held.get(key);
      if (signal.aborted) throw new DOMException('aborted', 'AbortError');
      const run = runs[id];
      if (segment === null) return run?.index ? Response.json(run.index) : new Response(null, { status: 404 });
      const bytes = run?.segments[segment];
      return bytes ? new Response(bytes) : new Response(null, { status: 404 });
    } finally {
      reading--;
    }
  };
  /** Holds the reads of `key` until the function it gives is called. */
  const hold = (key: string) => {
    let release = () => {};
    held.set(key, new Promise<void>((r) => (release = r)));
    return () => {
      held.delete(key);
      release();
    };
  };
  return { log, read, hold, signals, most: () => most };
}

/** A screen that notes what it was fed. */
function surface() {
  const fed: string[] = [];
  return {
    fed,
    reset: () => fed.push('reset'),
    message: (b: Uint8Array) => fed.push(b[0] === 3 ? `picture ${b[1]}` : `m${b[0]}`),
    pointer: (x: number, y: number) => fed.push(`pointer ${x},${y}`),
    place: (x: number, y: number) => fed.push(`place ${x},${y}`),
    hide: () => fed.push('hide'),
    destroy: () => fed.push('destroy'),
  };
}

/** Animation frames run by hand. */
function frames() {
  let tick: ((now: number) => void) | null = null;
  let now = 0;
  return {
    frames: (t: (now: number) => void) => {
      tick = t;
      return () => (tick = null);
    },
    /** `ms` of frames, a second apart at most (as a page in view has them); 0, one frame now. */
    pass: (ms: number) => {
      do {
        const step = Math.min(ms, 1_000);
        now += step;
        ms -= step;
        tick?.(now);
      } while (ms > 0);
    },
    /** Time passing with no frame. */
    skip: (ms: number) => {
      now += ms;
    },
  };
}

const settle = async () => {
  for (let i = 0; i < 20; i++) await new Promise((r) => setTimeout(r, 0));
};

function player(
  runs: Record<string, Run> = recordings(),
  ids = ['a', 'b', 'gone'],
  onstate?: (state: ReplayState) => void,
  ontime?: (at: number) => void,
) {
  const server = admin(runs);
  const screen = surface();
  const clock = frames();
  const states: ReplayState[] = [];
  const errors: string[] = [];
  const times: number[] = [];
  const replay = new Replayer(
    {
      runs: ids.map((id) => ({ id, live: id === 'b' })),
      read: server.read,
      ontime: (at) => {
        times.push(at);
        ontime?.(at);
      },
      onstate: (state, error) => {
        states.push(state);
        if (error) errors.push(error.message);
        onstate?.(state);
      },
    },
    screen,
    clock.frames,
    async () => true,
  );
  return { replay, server, screen, clock, states, errors, times, runs };
}

test('the stretches kept are every run’s, in order, joined, without their gaps, and a run whose index is gone holds none', async () => {
  const { replay, server } = player();
  assert.deepEqual(await replay.kept(), [
    { from: START, to: START + 20_000 },
    { from: START + 60_000, to: START + 70_000 },
    { from: START + 100_000, to: START + 105_000 },
  ]);
  assert.deepEqual(server.log.sort(), ['a/index', 'b/index', 'gone/index'], 'indexes alone');
  assert.deepEqual(joined([{ from: 5, to: 9 }, { from: 0, to: 5 }, { from: 7, to: 12 }, { from: 20, to: 30 }]), [
    { from: 0, to: 12 },
    { from: 20, to: 30 },
  ]);
  assert.equal(stretchesOf(recordings().a.index!).length, 2);
});

test('the indexes are read a few at a time, and each call reads them again', async () => {
  const runs: Record<string, Run> = {};
  for (let i = 0; i < 10; i++) runs[`r${i}`] = { ...recordings().b };
  const { replay, server } = player(runs, Object.keys(runs));
  assert.equal((await replay.kept()).length, 1);
  assert(server.most() <= 4, `${server.most()} at once`);
  // Deleted since: the next call says so.
  for (const id of Object.keys(runs)) runs[id]!.index = null;
  assert.deepEqual(await replay.kept(), []);
  assert.equal(server.log.length, 20);
});

test('a seek shows the moment, says the one shown (a later picture when the moment comes before its segment’s first), and pauses', async () => {
  const { replay, screen, states, times } = player();
  replay.seek(START + 100);
  await settle();
  assert.deepEqual(states, ['loading', 'paused']);
  assert.deepEqual(times, [START + 800], 'the first picture, which the moment comes before');
  assert.deepEqual(screen.fed, ['hide', 'reset', 'reset', 'm1', 'picture 0']);
  replay.seek(START + 6_000);
  await settle();
  assert.deepEqual(times.at(-1), START + 6_000);
  assert.deepEqual(screen.fed.slice(-5), ['reset', 'm1', 'picture 0', 'place 5,6', 'picture 1']);
});

test('a moment with no picture shows none, and only the latest seek draws or calls back', async () => {
  const { replay, screen, states, times, server } = player();
  replay.seek(START + 30_000);
  await settle();
  assert.deepEqual(states, ['loading', 'none']);
  assert.deepEqual(times, []);
  assert.equal(screen.fed.at(-1), 'hide');
  const release = server.hold('a/0');
  replay.seek(START + 5_000);
  await settle();
  replay.seek(START + 65_000);
  release();
  await settle();
  assert.deepEqual(times, [START + 65_000]);
  assert(!screen.fed.includes('picture 1'), 'nothing of the seek before');
  assert(server.signals[server.log.indexOf('a/0')]!.aborted, 'its read aborted');
  assert.deepEqual(states.slice(-2), ['loading', 'paused']);
});

test('playing goes on across the stretches, skipping what lies between them, into the next run, and ends past the last', async () => {
  const { replay, clock, states, times, screen } = player();
  await replay.kept();
  replay.seek(START + 15_000);
  await settle();
  replay.play();
  assert.equal(states.at(-1), 'playing');
  clock.pass(0);
  clock.pass(2_000);
  assert(times.includes(START + 17_000), 'a few times a second while it plays');
  clock.pass(3_000);
  await settle();
  assert(times.includes(START + 60_000), 'the next stretch, from its start');
  assert.equal(states.at(-1), 'playing');
  clock.pass(0);
  clock.pass(10_000);
  await settle();
  assert(times.includes(START + 100_000), 'the next run');
  clock.pass(0);
  clock.pass(5_000);
  await settle();
  assert.equal(states.at(-1), 'ended');
  assert.equal(times.at(-1), START + 105_000);
  assert(screen.fed.includes('pointer 7,8') && screen.fed.includes('picture 5'));
  assert(times.every((t, i) => i === 0 || t >= times[i - 1]!), 'onward only');
  // Ended, playing starts again from the first stretch.
  replay.play();
  await settle();
  assert.equal(times.at(-1), START + 800);
  assert.equal(states.at(-1), 'playing');
  replay.pause();
  assert.equal(states.at(-1), 'paused');
  clock.pass(1_000);
  assert.equal(times.at(-1), START + 800, 'paused, it stays');
});

test('playing from a moment with no picture starts at the next stretch', async () => {
  const { replay, states, times } = player();
  replay.seek(START + 30_000);
  await settle();
  replay.play();
  await settle();
  assert.deepEqual(times, [START + 60_000]);
  assert.equal(states.at(-1), 'playing');
});

test('a segment deleted since its index was read shows nothing, read again once; still listed, it is unavailable', async () => {
  const runs = recordings();
  const { replay, server, states, screen } = player(runs);
  await replay.kept();
  // Deleted for room, its index too.
  delete runs.a!.segments[1];
  runs.a!.index = { ...runs.a!.index!, segments: runs.a!.index!.segments.filter((s) => s.n !== 1) };
  replay.seek(START + 15_000);
  await settle();
  assert.equal(states.at(-1), 'none');
  assert.equal(screen.fed.at(-1), 'hide');
  assert.deepEqual(server.log.slice(3), ['a/0', 'a/1', 'a/index']);
  assert.equal(server.log.filter((k) => k === 'a/1').length, 1, 'not read again once its index no longer lists it');
  // Missing though its index lists it.
  delete runs.a!.segments[2];
  const before = server.log.length;
  replay.seek(START + 65_000);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
  assert.deepEqual(server.log.slice(before), ['a/2', 'a/index', 'a/2']);
});

test('playing past a segment deleted goes on from what is left after it', async () => {
  const runs = recordings();
  const { replay, clock, states, times } = player(runs);
  await replay.kept();
  replay.seek(START + 5_000);
  await settle();
  delete runs.a!.segments[1];
  runs.a!.index = { ...runs.a!.index!, segments: runs.a!.index!.segments.filter((s) => s.n !== 1) };
  replay.play();
  clock.pass(0);
  clock.pass(6_000);
  await settle();
  assert.equal(states.at(-1), 'playing');
  assert.equal(times.at(-1), START + 60_000);
});

test('a segment larger than its limit is not read, and a run deleted while shown shows nothing', async () => {
  const runs = recordings();
  runs.b!.segments[0] = new Uint8Array(REPLAY_SEGMENT_LIMIT + 1);
  const { replay, states, errors, screen } = player(runs);
  replay.seek(START + 101_000);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
  assert(/larger than/.test(errors.at(-1)!), errors.at(-1));
  replay.seek(START + 65_000);
  await settle();
  assert.equal(states.at(-1), 'paused');
  runs.a!.index = null;
  assert.deepEqual(await replay.kept(), [{ from: START + 100_000, to: START + 105_000 }]);
  assert.equal(states.at(-1), 'none');
  assert.equal(screen.fed.at(-1), 'hide');
});

test('destroyed, it aborts its reads, takes its screen away and calls nothing back', async () => {
  const { replay, server, screen, states, times } = player();
  server.hold('a/0');
  replay.seek(START + 5_000);
  await settle();
  replay.destroy();
  const [before, said] = [states.length, times.length];
  await settle();
  assert(server.signals.at(-1)!.aborted);
  assert.equal(screen.fed.at(-1), 'destroy');
  replay.seek(START + 65_000);
  replay.play();
  await settle();
  assert.equal(states.length, before);
  assert.equal(times.length, said);
  assert(await replay.kept().then(() => false, () => true), 'it reads no more');
});

test('playing on from a moment before its segment’s first picture starts the clock at that picture', async () => {
  const { replay, clock, times } = player();
  replay.seek(START + 100);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(300);
  assert.equal(times.at(-1), START + 1_100);
});

test('a run first in the order takes the moments it holds while another plays through them', async () => {
  const runs: Record<string, Run> = recordings();
  runs.inner = {
    index: { started: START + 2_000, segments: [{ n: 0, start: 0, end: 5_000, size: 1, starts: 'watch' }], stopped: null, recording: false },
    segments: { 0: records([0, Kind.Message, picture(9)]) },
  };
  const { replay, clock, times, screen } = player(runs, ['inner', 'a']);
  replay.seek(START + 1_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(1_000);
  await settle();
  assert.equal(times.at(-1), START + 2_000);
  assert.equal(screen.fed.at(-1), 'picture 9', 'the run first in the order, from where it starts');
});

test('a seek while playing to a segment deleted since shows none rather than going on past it', async () => {
  const runs = recordings();
  const { replay, states } = player(runs);
  await replay.kept();
  replay.seek(START + 65_000);
  await settle();
  replay.play();
  delete runs.a!.segments[1];
  runs.a!.index = { ...runs.a!.index!, segments: runs.a!.index!.segments.filter((s) => s.n !== 1) };
  replay.seek(START + 15_000);
  await settle();
  assert.equal(states.at(-1), 'none');
});

test('a run deleted while a seek into it reads shows nothing of it', async () => {
  const runs = recordings();
  const { replay, server, states, screen } = player(runs);
  await replay.kept();
  const release = server.hold('a/2');
  replay.seek(START + 65_000);
  await settle();
  runs.a!.index = null;
  await replay.kept();
  release();
  await settle();
  assert.equal(states.at(-1), 'none');
  assert(!screen.fed.includes('picture 4'), 'nothing of it drawn');
});

test('a callback that seeks is the latest: what called it calls back no more', async () => {
  let armed = false;
  const { replay, times, states } = player(recordings(), ['a', 'b', 'gone'], (state) => {
    if (state === 'paused' && armed) {
      armed = false;
      replay.seek(START + 30_000);
    }
  });
  replay.seek(START + 5_000);
  await settle();
  replay.play();
  const said = times.length;
  armed = true;
  replay.pause();
  await settle();
  assert.equal(states.at(-1), 'none');
  assert.equal(times.length, said, 'the pause before the seek reported nothing after it');
});

test('a segment missing though listed, read ahead, is read twice and its index once, not again when playing reaches it', async () => {
  const runs = recordings();
  delete runs.a!.segments[1];
  const { replay, server, clock, states } = player(runs);
  await replay.kept();
  replay.seek(START + 5_000);
  await settle();
  replay.play();
  clock.pass(0);
  await settle();
  clock.pass(6_000);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
  assert.equal(server.log.filter((k) => k === 'a/1').length, 2);
  assert.equal(server.log.filter((k) => k === 'a/index').length, 2, 'kept()’s, then the one the 404 asked for');
});

test('a picture that fails to draw stops what it was feeding: nothing after it is fed or read', async () => {
  const { replay, screen, states, server } = player();
  const message = screen.message;
  screen.message = (b) => {
    const n = message(b);
    if (b[0] === 3 && b[1] === 1) replay.broken(new Error('it would not decode'));
    return n;
  };
  replay.seek(START + 12_000);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
  assert(!screen.fed.includes('picture 2'), 'nothing after it');
  assert(!server.log.includes('a/1'));
});

/** `a` with a run first in the order from `from` to `from` + 5 s, whose index is gone until `shown`. */
function ahead(from: number, shown = true) {
  const runs: Record<string, Run> = recordings();
  runs.inner = {
    index: shown ? { started: START + from, segments: [{ n: 0, start: 0, end: 5_000, size: 1, starts: 'watch' }], stopped: null, recording: false } : null,
    segments: { 0: records([0, Kind.Message, picture(9)]) },
  };
  return runs;
}

test('playing up to where a run first in the order starts reads nothing of the other past it', async () => {
  const { replay, clock, server, screen } = player(ahead(10_000), ['inner', 'a']);
  server.hold('a/1');
  replay.seek(START + 9_990);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(16);
  await settle();
  assert(!server.log.includes('a/1'));
  assert.equal(screen.fed.at(-1), 'picture 9');
});

test('a run first in the order found while a seek reads still takes its moments', async () => {
  const runs = ahead(2_000, false);
  const { replay, clock, server, screen, times } = player(runs, ['inner', 'a']);
  const release = server.hold('a/0');
  replay.seek(START + 1_000);
  await settle();
  runs.inner!.index = { started: START + 2_000, segments: [{ n: 0, start: 0, end: 5_000, size: 1, starts: 'watch' }], stopped: null, recording: false };
  await replay.kept();
  release();
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(1_500);
  await settle();
  assert(times.includes(START + 2_000));
  assert.equal(screen.fed.at(-1), 'picture 9');
});

test('a segment configured with no picture yet shows none', async () => {
  const runs: Record<string, Run> = recordings();
  runs.a!.segments[0] = records([0, Kind.Message, [1]]);
  runs.a!.index = { ...runs.a!.index!, segments: [{ n: 0, start: 0, end: 10_000, size: 1, starts: 'watch' }] };
  const { replay, states, screen, times } = player(runs);
  replay.seek(START + 1_000);
  await settle();
  assert.equal(states.at(-1), 'none');
  assert.equal(screen.fed.at(-1), 'hide');
  assert.deepEqual(times, []);
});

test('paused by a callback at a stretch’s end, it stays there', async () => {
  let replay: Replayer | null = null;
  const made = player(recordings(), ['a', 'b', 'gone'], undefined, (at) => {
    if (at === START + 20_000) replay?.pause();
  });
  replay = made.replay;
  const { clock, states, times } = made;
  replay.seek(START + 19_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(1_000);
  await settle();
  assert.equal(states.at(-1), 'paused');
  assert.equal(times.at(-1), START + 20_000);
  assert(!times.includes(START + 60_000));
});

test('ended on a run deleted since, it shows none once the indexes are read again', async () => {
  const { replay, clock, states, screen, runs } = player();
  replay.seek(START + 104_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(1_000);
  await settle();
  assert.equal(states.at(-1), 'ended');
  runs.b!.index = null;
  assert.deepEqual(await replay.kept(), [
    { from: START, to: START + 20_000 },
    { from: START + 60_000, to: START + 70_000 },
  ]);
  assert.equal(states.at(-1), 'none');
  assert.equal(screen.fed.at(-1), 'hide');
});

test('playing asked for by a callback while a seek starts waits for it: a seek into a gap shows none', async () => {
  let replay: Replayer | null = null;
  let armed = true;
  const made = player(recordings(), ['a', 'b', 'gone'], (state) => {
    if (state === 'loading' && armed) {
      armed = false;
      replay?.play();
    }
  });
  replay = made.replay;
  replay.seek(START + 30_000);
  await settle();
  assert.equal(made.states.at(-1), 'none');
});

test('ended on a watch’s last picture, the gap after it starts nothing over: the picture and the arrow stay', async () => {
  const runs: Record<string, Run> = recordings();
  runs.b!.segments[0] = records([0, Kind.Message, picture(5)], [4_999, Kind.Message, picture(6)], [5_000, Kind.Gap, []]);
  const { replay, clock, states, screen } = player(runs);
  replay.seek(START + 104_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(1_000);
  await settle();
  assert.equal(states.at(-1), 'ended');
  assert.equal(screen.fed.at(-1), 'picture 6');
});

test('a seek into a run whose first picture comes after a run first in the order starts shows none; playing goes on into that run', async () => {
  const { replay, clock, states, screen, times } = player(ahead(500), ['inner', 'a']);
  replay.seek(START + 100);
  await settle();
  assert.equal(states.at(-1), 'none');
  assert(!screen.fed.includes('picture 0'));
  replay.play();
  await settle();
  clock.pass(0);
  clock.pass(500);
  await settle();
  assert(times.includes(START + 500));
  assert.equal(screen.fed.at(-1), 'picture 9');
});

test('playing goes on through a stretch with nothing drawn, showing nothing, into the next', async () => {
  const runs: Record<string, Run> = recordings();
  runs.a!.segments[0] = records([0, Kind.Message, [1]], [100, Kind.Gap, []]);
  runs.a!.index = { ...runs.a!.index!, segments: [{ n: 0, start: 0, end: 10_000, size: 1, starts: 'watch' }, runs.a!.index!.segments[2]!] };
  const { replay, clock, states, screen, times } = player(runs);
  replay.seek(START + 1_000);
  await settle();
  assert.equal(states.at(-1), 'none');
  replay.play();
  await settle();
  assert.equal(states.at(-1), 'playing');
  assert.equal(screen.fed.at(-1), 'hide');
  clock.pass(0);
  clock.pass(9_000);
  await settle();
  assert(times.includes(START + 60_000));
  assert.equal(screen.fed.at(-1), 'picture 4');
});

test('a run deleted while it plays leaves nothing of it shown', async () => {
  const runs: Record<string, Run> = recordings();
  const { replay, clock, states, screen } = player(runs, ['a']);
  replay.seek(START + 5_000);
  await settle();
  runs.a!.index = null;
  delete runs.a!.segments[1];
  replay.play();
  clock.pass(0);
  clock.pass(6_000);
  await settle();
  assert.equal(states.at(-1), 'ended');
  assert.equal(screen.fed.at(-1), 'hide');
});

test('a message that throws while playing makes it unavailable rather than stopping its clock', async () => {
  const { replay, clock, states, screen } = player();
  replay.seek(START + 1_000);
  await settle();
  const message = screen.message;
  screen.message = (b) => {
    if (b[0] === 3 && b[1] === 1) throw new Error('out of its order');
    return message(b);
  };
  replay.play();
  clock.pass(0);
  clock.pass(5_000);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
});

test('a message that throws in the next segment while playing makes it unavailable', async () => {
  const { replay, clock, states, screen } = player();
  replay.seek(START + 9_900);
  await settle();
  const message = screen.message;
  screen.message = (b) => {
    if (b[0] === 3 && b[1] === 2) throw new Error('out of its order');
    return message(b);
  };
  replay.play();
  clock.pass(0);
  clock.pass(200);
  await settle();
  assert.equal(states.at(-1), 'unavailable');
});

test('a run found deleted by reading ahead shows nothing more of it, and playing goes on to the next', async () => {
  const runs: Record<string, Run> = recordings();
  const { replay, clock, states, screen } = player(runs);
  replay.seek(START + 5_000);
  await settle();
  runs.a!.index = null;
  delete runs.a!.segments[1];
  replay.play();
  clock.pass(0);
  await settle();
  assert(screen.fed.includes('hide'));
  assert.equal(screen.fed.at(-1), 'picture 5');
  assert.equal(states.at(-1), 'playing');
});

test('a run found deleted by kept() while it plays goes on to the next', async () => {
  const runs: Record<string, Run> = recordings();
  const { replay, clock, states, screen } = player(runs);
  replay.seek(START + 5_000);
  await settle();
  replay.play();
  clock.pass(0);
  await settle();
  runs.a!.index = null;
  await replay.kept();
  await settle();
  assert.equal(states.at(-1), 'playing');
  assert.equal(screen.fed.at(-1), 'picture 5');
});

test('seek(kept[0].from) then play() goes on past a first watch with nothing drawn', async () => {
  const runs: Record<string, Run> = recordings();
  runs.a!.segments[0] = records([0, Kind.Message, [1]], [100, Kind.Gap, []]);
  runs.a!.index = { ...runs.a!.index!, segments: [{ n: 0, start: 0, end: 10_000, size: 1, starts: 'watch' }, runs.a!.index!.segments[2]!] };
  const { replay, clock, screen } = player(runs);
  const kept = await replay.kept();
  replay.seek(kept[0]!.from);
  replay.play();
  await settle();
  clock.pass(0);
  clock.pass(10_000);
  await settle();
  assert.equal(screen.fed.at(-1), 'picture 4');
});

test('a seek places the arrow where the agent last acted without showing that past action as a press', async () => {
  const { replay, screen } = player();
  replay.seek(START + 66_000);
  await settle();
  assert.equal(screen.fed.at(-1), 'place 7,8');
  assert(!screen.fed.includes('pointer 7,8'));
});

test('played on after a pause, it goes on from where it paused, however long the pause', async () => {
  const { replay, clock, times } = player();
  replay.seek(START + 1_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.pass(500);
  replay.pause();
  // The page was in the background: no frame for a minute, then playing again.
  clock.skip(60_000);
  replay.play();
  clock.pass(0);
  clock.pass(300);
  assert.equal(times.at(-1), START + 1_800);
});

test('frames held back for long are not played through', async () => {
  const { replay, clock, times } = player();
  replay.seek(START + 1_000);
  await settle();
  replay.play();
  clock.pass(0);
  clock.skip(60_000);
  clock.pass(0);
  assert.equal(times.at(-1), START + 2_000);
});
