// The last picture this page has of each session: opened again, a session shows it, dimmed under its shimmer, until its
// own screen is whole again, so going from one session to another shows something at once whatever the network. One is
// what the page itself showed of the session last, or what the admin took of its screen as a person was about to open
// it (see `prefetchPicture`); the newest stands. Kept in this page's memory alone, for the few sessions seen last; a
// session no longer listed as running loses its own, and the login's end loses them all, along with any taken under it
// that arrives after.

/** How many sessions' pictures are kept. */
const MOST = 6;
/** How wide a kept picture is at most: it stands in for a moment, dimmed. */
export const PICTURE_WIDTH = 1280;
/** How often a session shown copies its screen: the picture kept is at most this old. */
export const PICTURE_EVERY_MS = 1500;

interface Kept {
  picture: HTMLCanvasElement;
  /** When it was taken: between `asked` and `at` (`performance.now`; the same for the page's own). */
  asked: number;
  at: number;
  /** The page's own copy, not the admin's. */
  own: boolean;
}
const kept = new Map<string, Kept>();
/** When each session closed from here was forgotten (`performance.now`): a picture of it asked for before, arriving
 * late, is not kept. Remembered for CLOSED_FOR_MS, far past the admin's deadline for one. */
const closed = new Map<string, number>();
const CLOSED_FOR_MS = 60_000;
/** How many views hold each session's picture (see `holdPicture`). */
const held = new Map<string, number>();
/** Told whenever the pictures change (see `watchPictures`). */
const watchers = new Set<() => void>();
const changed = () => watchers.forEach((watcher) => watcher());
/** Which login the pictures are of: each end of one starts the next. */
let era = 0;

/** The login a picture taken now is of, for `keepPicture`. */
export const pictureEra = (): number => era;

/** Keeps `picture` as session `id`'s last, the newest of all: taken between `asked` and `at` (the admin's, asked for
 * then and answered then), or at `at` (the page's own, when no `asked` is said). Not one asked for under a login that has ended since or before the
 * session was closed from here, nor one older than the one kept for certain (taken after it was answered); of two that
 * may be either, the page's own (sharper) stands, else the one that came last. The oldest beyond MOST go. */
export function keepPicture(id: string, picture: HTMLCanvasElement, takenIn: number, at = performance.now(), asked?: number): void {
  const own = asked === undefined;
  const from = asked ?? at;
  if (takenIn !== era || (closed.get(id) ?? -Infinity) >= from) return;
  const before = kept.get(id);
  if (before && (before.asked > at || (before.own && !own && before.at >= from))) return;
  kept.delete(id);
  kept.set(id, { picture, asked: from, at, own });
  // The oldest taken go, whichever arrived last (of two taken at once, the one kept first); never one a view holds.
  while (kept.size > MOST) {
    let oldest: string | null = null;
    for (const [other, { at }] of kept) if (!held.has(other) && (oldest === null || at < kept.get(oldest)!.at)) oldest = other;
    if (oldest === null) break;
    kept.delete(oldest);
  }
  changed();
}

/** Keeps session `id`'s picture from going to make room, while a view opening the session may show it (the session no
 * longer running, its close, or the login's end still take it). Returns what lets it go. */
export function holdPicture(id: string): () => void {
  held.set(id, (held.get(id) ?? 0) + 1);
  return () => {
    const left = (held.get(id) ?? 1) - 1;
    if (left > 0) held.set(id, left);
    else held.delete(id);
  };
}

/** Calls `watcher` whenever the pictures change (one kept, one gone): a view waiting for its screen asks whether its own
 * is still kept, or a newer one came. Returns what stops it. */
export function watchPictures(watcher: () => void): () => void {
  watchers.add(watcher);
  return () => watchers.delete(watcher);
}

/** Forgets session `id`'s picture, and any taken before now that arrives later: it was closed from here. */
export function forgetPicture(id: string): void {
  const now = performance.now();
  for (const [other, at] of closed) if (now - at > CLOSED_FOR_MS) closed.delete(other);
  closed.set(id, now);
  if (kept.delete(id)) changed();
}

/** Session `id`'s last picture, if this page keeps one. */
export const lastPicture = (id: string): HTMLCanvasElement | null => kept.get(id)?.picture ?? null;

/** When session `id`'s last picture was taken (`performance.now`), if this page keeps one. */
export const pictureAt = (id: string): number | null => kept.get(id)?.at ?? null;

/** Forgets the pictures of every session but `running`'s. */
export function keepOnly(running: ReadonlySet<string>): void {
  const before = kept.size;
  for (const id of kept.keys()) if (!running.has(id)) kept.delete(id);
  if (kept.size !== before) changed();
}

/** Forgets every picture: the login is over, and so is any picture taken under it. */
export function forgetPictures(): void {
  kept.clear();
  closed.clear();
  era++;
  changed();
}
