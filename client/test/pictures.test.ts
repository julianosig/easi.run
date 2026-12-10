import assert from 'node:assert/strict';
import { test } from 'node:test';
import { Coverage } from '../src/coverage.ts';
import type { SessionInfo } from '../src/ui/api.ts';
import { everListed, forgetListed, rememberListed } from '../src/ui/listed.ts';
import { forgetPicture, forgetPictures, holdPicture, keepOnly, keepPicture, lastPicture, pictureEra, watchPictures } from '../src/ui/pictures.ts';

// A picture stands in for the canvas a session's screen was copied onto: only who it is matters here.
const picture = (name: string) => ({ name }) as unknown as HTMLCanvasElement;
const nameOf = (id: string) => (lastPicture(id) as unknown as { name: string } | null)?.name ?? null;
const id = (n: number) => n.toString(16).padStart(12, '0');
const keep = (n: number, name: string) => keepPicture(id(n), picture(name), pictureEra());

test('a session opened again finds the last picture kept of it, the newest kept for each', () => {
  forgetPictures();
  assert.equal(lastPicture(id(1)), null);
  keep(1, 'first');
  keep(1, 'second');
  assert.equal(nameOf(id(1)), 'second');
});

test('only the few sessions seen last keep a picture, whichever was kept again', () => {
  forgetPictures();
  for (let n = 1; n <= 6; n++) keep(n, `p${n}`);
  // Kept again, the first is the newest: the next one goes in place of the second.
  keep(1, 'again');
  keep(7, 'p7');
  assert.equal(lastPicture(id(2)), null);
  for (const n of [1, 3, 4, 5, 6, 7]) assert(lastPicture(id(n)) !== null, `session ${n}`);
});

test('a session no longer listed as running loses its picture, and the end of the login loses them all', () => {
  forgetPictures();
  keep(1, 'a');
  keep(2, 'b');
  keepOnly(new Set([id(2)]));
  assert.equal(lastPicture(id(1)), null);
  assert.equal(nameOf(id(2)), 'b');
  // The sidebar's listing prunes them as it reads what runs: a failed session is not running.
  keep(3, 'c');
  keep(4, 'd');
  rememberListed([{ id: id(3), url: 'https://a.example/' } as SessionInfo, { id: id(4), url: 'https://b.example/', failed: { code: 'x' } } as unknown as SessionInfo]);
  assert.equal(lastPicture(id(2)), null);
  assert.equal(lastPicture(id(4)), null);
  assert.equal(nameOf(id(3)), 'c');
  forgetListed();
  assert.equal(lastPicture(id(3)), null);
});

test('a picture taken before the one kept, arriving after it, leaves the newer one', () => {
  forgetPictures();
  let told = 0;
  const stop = watchPictures(() => told++);
  keepPicture(id(1), picture('left'), pictureEra(), 2000);
  assert.equal(told, 1, 'a view waiting for its screen hears of one kept');
  // The admin's, asked for before the view left: older than what the view kept as it left.
  keepPicture(id(1), picture('asked'), pictureEra(), 1000);
  assert.equal(nameOf(id(1)), 'left');
  assert.equal(told, 1);
  keepPicture(id(1), picture('later'), pictureEra(), 3000);
  assert.equal(nameOf(id(1)), 'later');
  stop();
});

test('a session closed from here keeps no picture taken before it closed, arriving after', () => {
  forgetPictures();
  const before = performance.now();
  forgetPicture(id(1));
  // Answered after the close, asked for before it.
  keepPicture(id(1), picture('late'), pictureEra(), performance.now() + 1, before);
  assert.equal(lastPicture(id(1)), null);
});

test('past the few kept, the one taken longest ago goes, whichever arrived last', () => {
  forgetPictures();
  for (let n = 1; n <= 6; n++) keepPicture(id(n), picture(`p${n}`), pictureEra(), 1000 + n);
  // Taken before all of them, arriving last: it is the one that goes.
  keepPicture(id(7), picture('slow'), pictureEra(), 500);
  assert.equal(lastPicture(id(7)), null);
  for (let n = 1; n <= 6; n++) assert(lastPicture(id(n)) !== null, `session ${n}`);
});

test('a picture a view holds is never the one that goes to make room, but goes with its session', () => {
  forgetPictures();
  keepPicture(id(1), picture('shown'), pictureEra(), 100);
  const release = holdPicture(id(1));
  for (let n = 2; n <= 7; n++) keepPicture(id(n), picture(`p${n}`), pictureEra(), 1000 + n);
  assert.equal(nameOf(id(1)), 'shown');
  assert.equal(lastPicture(id(2)), null, 'the oldest not held');
  keepOnly(new Set([id(3)]));
  assert.equal(lastPicture(id(1)), null, 'no longer running');
  release();
});

test('of the admin\'s picture and the page\'s own taken while it was on its way, the page\'s stands, whichever came first', () => {
  forgetPictures();
  // The admin's, asked for at 100 and answered at 300; the page's own copy at 200.
  keepPicture(id(1), picture('admin'), pictureEra(), 300, 100);
  keepPicture(id(1), picture('own'), pictureEra(), 200);
  assert.equal(nameOf(id(1)), 'own');
  forgetPictures();
  keepPicture(id(1), picture('own'), pictureEra(), 200);
  keepPicture(id(1), picture('admin'), pictureEra(), 300, 100);
  assert.equal(nameOf(id(1)), 'own');
  // Even asked for and answered at the same moment as the page's own (a coarse clock).
  keepPicture(id(1), picture('admin'), pictureEra(), 200, 200);
  assert.equal(nameOf(id(1)), 'own');
  // Asked for after the page's own: newer for certain.
  keepPicture(id(1), picture('fresh'), pictureEra(), 500, 400);
  assert.equal(nameOf(id(1)), 'fresh');
});

test('a picture taken under a login that has ended since is not kept', () => {
  forgetPictures();
  const taken = pictureEra();
  forgetPictures();
  keepPicture(id(1), picture('late'), taken);
  assert.equal(lastPicture(id(1)), null);
});

test('a screen is whole once every cell of it has been covered whole, the screen edge closing the last ones', () => {
  const coverage = new Coverage();
  assert.equal(coverage.whole, false);
  coverage.reset(200, 100);
  assert.equal(coverage.mark({ x: 0, y: 0, w: 128, h: 100 }), false);
  // A part narrower than a cell covers none; nor does one with no size.
  assert.equal(coverage.mark({ x: 128, y: 0, w: 1, h: 100 }), false);
  assert.equal(coverage.mark({ x: 150, y: 0, w: 0, h: 100 }), false);
  // Two halves of what the display draws as one 64-pixel tile fill it as well.
  assert.equal(coverage.mark({ x: 128, y: 0, w: 32, h: 100 }), false);
  assert.equal(coverage.whole, false);
  // The last column ends at the screen's edge, 4 pixels into its cell.
  assert.equal(coverage.mark({ x: 160, y: 0, w: 40, h: 100 }), true);
  assert.equal(coverage.whole, true);
  // Once whole, nothing more makes it whole again; a new configuration starts over.
  assert.equal(coverage.mark({ x: 0, y: 0, w: 64, h: 64 }), false);
  coverage.reset(128, 64);
  assert.equal(coverage.whole, false);
  // What a move lands is drawn where all its source was.
  coverage.mark({ x: 0, y: 0, w: 64, h: 64 });
  assert.equal(coverage.covers({ x: 0, y: 0, w: 64, h: 64 }), true);
  assert.equal(coverage.covers({ x: 32, y: 0, w: 64, h: 64 }), false);
});

test('a view showing a picture hears when the page forgets it, and stops hearing once it stops watching', () => {
  forgetPictures();
  keep(1, 'a');
  let told = 0;
  const stop = watchPictures(() => told++);
  keepOnly(new Set([id(1)]));
  assert.equal(told, 0, 'nothing went');
  keepOnly(new Set());
  assert.equal(told, 1);
  stop();
  forgetPictures();
  assert.equal(told, 1);
});

test('until something lists the sessions, a view knows of its own alone; once listed, the listing says what runs', () => {
  forgetListed();
  assert.equal(everListed(), false);
  rememberListed([]);
  assert.equal(everListed(), true);
  forgetListed();
  assert.equal(everListed(), false);
});
