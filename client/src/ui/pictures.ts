// The last picture this page showed of each session: opened again, a session shows it, dimmed, until its own screen
// is whole again, so going from one session to another shows something at once whatever the network. Kept in this
// page's memory alone, for the few sessions seen last; a session no longer listed as running loses its own, and the
// login's end loses them all, along with any taken under it that arrives after.

/** How many sessions' pictures are kept. */
const MOST = 6;
/** How wide a kept picture is at most: it stands in for a moment, dimmed. */
export const PICTURE_WIDTH = 1280;
/** How often a session shown copies its screen: the picture kept is at most this old. */
export const PICTURE_EVERY_MS = 1500;

const kept = new Map<string, HTMLCanvasElement>();
/** Told whenever a picture goes (see `watchPictures`). */
const watchers = new Set<() => void>();
const gone = () => watchers.forEach((watcher) => watcher());
/** Which login the pictures are of: each end of one starts the next. */
let era = 0;

/** The login a picture taken now is of, for `keepPicture`. */
export const pictureEra = (): number => era;

/** Keeps `picture` as session `id`'s last, the newest of all, unless it was taken under a login that has ended since;
 * the oldest beyond MOST go. */
export function keepPicture(id: string, picture: HTMLCanvasElement, takenIn: number): void {
  if (takenIn !== era) return;
  kept.delete(id);
  kept.set(id, picture);
  for (const oldest of kept.keys()) {
    if (kept.size <= MOST) break;
    kept.delete(oldest);
    gone();
  }
}

/** Calls `watcher` whenever a picture goes (a session no longer running, the login's end): a view showing one asks
 * whether its own is still kept. Returns what stops it. */
export function watchPictures(watcher: () => void): () => void {
  watchers.add(watcher);
  return () => watchers.delete(watcher);
}

/** Forgets session `id`'s picture: it was closed from here. */
export function forgetPicture(id: string): void {
  if (kept.delete(id)) gone();
}

/** Session `id`'s last picture, if this page keeps one. */
export const lastPicture = (id: string): HTMLCanvasElement | null => kept.get(id) ?? null;

/** Forgets the pictures of every session but `running`'s. */
export function keepOnly(running: ReadonlySet<string>): void {
  const before = kept.size;
  for (const id of kept.keys()) if (!running.has(id)) kept.delete(id);
  if (kept.size !== before) gone();
}

/** Forgets every picture: the login is over, and so is any picture taken under it. */
export function forgetPictures(): void {
  kept.clear();
  era++;
  gone();
}
