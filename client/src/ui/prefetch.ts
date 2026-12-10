// A running session's screen as it is now, asked of the admin as a person is about to open the session (a pointer on it
// in the sidebar, a press, the keyboard's focus): kept as its last picture (pictures.ts), it shows at once, dimmed,
// while the session's own stream connects. Light on purpose: one small keyframe (admin/src/picture.rs), asked only then,
// at most once every few seconds for a session, and never of one whose picture here is as recent.

import { probeCodecs } from '../decoder.ts';
import { AV1_CODEC_STRING, CODEC_AV1 } from '../protocol.ts';
import { known } from './listed.ts';
import { keepPicture, pictureAt, pictureEra } from './pictures.ts';

/** A session's picture is asked again only past this, and not while the one kept is younger. */
export const PREFETCH_EVERY_MS = 5000;
/** How long one may take, its body and decoding included, before it is given up (the admin's own deadline is 3 s). */
const GIVE_UP_MS = 5000;

/** When each session's picture was last asked for (`performance.now`), and those still on their way. */
const asked = new Map<string, number>();
const inFlight = new Set<string>();

/** Asks for session `id`'s screen, unless it was asked for or seen recently, or the session is not listed as running. */
export function prefetchPicture(id: string): void {
  const now = performance.now();
  for (const [other, at] of asked) if (now - at >= PREFETCH_EVERY_MS && !inFlight.has(other)) asked.delete(other);
  const listed = known(id);
  if (!listed || listed.failed || inFlight.has(id)) return;
  if (now - (asked.get(id) ?? -Infinity) < PREFETCH_EVERY_MS) return;
  if (now - (pictureAt(id) ?? -Infinity) < PREFETCH_EVERY_MS) return;
  asked.set(id, now);
  inFlight.add(id);
  // The next one waits from when this one is done, whatever became of it.
  void take(id, pictureEra(), now).finally(() => {
    inFlight.delete(id);
    asked.set(id, performance.now());
  });
}

async function take(id: string, era: number, asked: number): Promise<void> {
  try {
    if (((await probeCodecs()).codecs & CODEC_AV1) === 0) return;
    const response = await fetch(`/api/sessions/${id}/picture`, {
      cache: 'no-store',
      credentials: 'same-origin',
      signal: AbortSignal.timeout(GIVE_UP_MS),
    });
    if (response.status !== 200) return;
    // Taken as the admin answered: what the screen was then.
    const at = performance.now();
    const picture = await decode(await response.arrayBuffer());
    // Only of a session still listed as running: one that stopped meanwhile keeps none.
    const listed = known(id);
    if (picture && listed && !listed.failed) keepPicture(id, picture, era, at, asked);
  } catch {
    // No picture: the session opens as it would have.
  }
}

/** One AV1 keyframe, drawn on a canvas of its size; null if the browser could not decode it. */
async function decode(keyframe: ArrayBuffer): Promise<HTMLCanvasElement | null> {
  let picture: HTMLCanvasElement | null = null;
  let failed = false;
  const decoder = new VideoDecoder({
    output(frame) {
      const canvas = document.createElement('canvas');
      canvas.width = frame.displayWidth;
      canvas.height = frame.displayHeight;
      canvas.getContext('2d', { alpha: false })?.drawImage(frame, 0, 0);
      frame.close();
      picture = canvas;
    },
    error() {
      failed = true;
    },
  });
  try {
    decoder.configure({ codec: AV1_CODEC_STRING });
    decoder.decode(new EncodedVideoChunk({ type: 'key', timestamp: 0, data: keyframe }));
    // Given up past its time as the request is: a decoder that never finishes keeps nothing, and is closed.
    let late: ReturnType<typeof setTimeout> | undefined;
    const giveUp = new Promise<never>((_, reject) => (late = setTimeout(() => reject(new Error('too late')), GIVE_UP_MS)));
    await Promise.race([decoder.flush(), giveUp]).finally(() => clearTimeout(late));
  } catch {
    return null;
  } finally {
    if (decoder.state !== 'closed') decoder.close();
  }
  return failed ? null : picture;
}

/** The rests under way on a session's link, by session, and how many links to each are on the page. */
const resting = new Map<string, ReturnType<typeof setTimeout>>();
const links = new Map<string, number>();
/** How long a pointer rests on a session before its picture is asked for: one passing over the list asks for none, and
 * neither does the list moving under a pointer that stays still (sessions closing). */
const REST_MS = 80;

/** An attachment for a link that opens session `id` (none when null): its picture is asked for as a pointer rests on
 * it or presses it, or the keyboard focuses it. */
export const prefetchOn = (id: string | null) => (link: HTMLElement) => {
  if (id === null) return;
  // Kept apart from the link: a listing read again redraws it, and a rest under way goes on.
  const now = () => {
    clearTimeout(resting.get(id));
    resting.delete(id);
    prefetchPicture(id);
  };
  const moves = () => {
    clearTimeout(resting.get(id));
    resting.set(id, setTimeout(now, REST_MS));
  };
  const leaves = () => {
    clearTimeout(resting.get(id));
    resting.delete(id);
  };
  links.set(id, (links.get(id) ?? 0) + 1);
  link.addEventListener('pointermove', moves);
  link.addEventListener('pointerleave', leaves);
  link.addEventListener('pointerdown', now);
  link.addEventListener('focus', now);
  return () => {
    // A link drawn again is back at once; one gone for good (the sidebar left) ends its rest.
    links.set(id, (links.get(id) ?? 1) - 1);
    queueMicrotask(() => {
      if ((links.get(id) ?? 0) > 0) return;
      links.delete(id);
      leaves();
    });
    link.removeEventListener('pointermove', moves);
    link.removeEventListener('pointerleave', leaves);
    link.removeEventListener('pointerdown', now);
    link.removeEventListener('focus', now);
  };
};
