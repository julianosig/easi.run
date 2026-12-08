// Whether a newer release than the one this installation runs is out, read once a page: the sidebar then shows a
// pill (SessionList.svelte) that opens what changed and the command that moves it there (UpdateNotice.svelte). The
// release it runs is the admin's (`/api/me`); the latest, what https://easi.run/release.json names, with the releases
// before it, and what changed, https://easi.run/changelog.json. Hidden for a release, it stays hidden until a newer
// one is out.
import { me } from './api.ts';

const HIDDEN = 'easi-run-update-hidden';
const COMMIT = /^[0-9a-f]{40}$/;

export type Release = { commit: string; date: string; changes: Record<string, string>[] };

/** The newer release (its commit), null with none or hidden; and the releases since the one it runs, newest first. */
export const update = $state<{ latest: string | null; releases: Release[] }>({ latest: null, releases: [] });

/** Whether a look is under way or done; and whether a view asked for one while it was under way. */
let checked = false;
let askedAgain = false;

/** The release hidden on this page, for when the browser keeps nothing (its storage refused). */
let hiddenHere: string | null = null;

const hidden = (): string | null => {
  try {
    return localStorage.getItem(HIDDEN);
  } catch {
    return null;
  }
};

/** Looks once a page, or again on the next view after it could not (offline, say): until then there is nothing to
 * say. */
export function checkForUpdate(): void {
  if (checked) {
    askedAgain = true;
    return;
  }
  checked = true;
  askedAgain = false;
  check().catch(() => {
    checked = false;
    // A view opened while it looked: it looks once more for that one.
    if (askedAgain) checkForUpdate();
  });
}

async function check() {
  const running = (await me()).release;
  if (!running) return;
  const answer = await fetch('https://easi.run/release.json', { cache: 'no-store', credentials: 'omit', referrerPolicy: 'no-referrer' });
  if (!answer.ok) throw new Error(`release.json: ${answer.status}`);
  const { commit, earlier } = (await answer.json()) as { commit?: unknown; earlier?: unknown };
  // Newer only when the release it runs is one of the earlier ones (a later one, or one never published, is not).
  const older = Array.isArray(earlier) && earlier.includes(running);
  if (typeof commit === 'string' && COMMIT.test(commit) && older && commit !== hidden() && commit !== hiddenHere) {
    update.latest = commit;
    // What changed, when it can be read: the command is there either way, and a view opened later looks again.
    update.releases = await since([commit, ...(earlier as unknown[])], running);
  }
}

/** The changelog's releases newer than `running`, newest first, by their place in `order` (latest first). */
async function since(order: unknown[], running: string): Promise<Release[]> {
  const answer = await fetch('https://easi.run/changelog.json', { cache: 'no-store', credentials: 'omit', referrerPolicy: 'no-referrer' });
  if (!answer.ok) throw new Error(`changelog.json: ${answer.status}`);
  const listed = ((await answer.json()) as { releases?: unknown }).releases;
  if (!Array.isArray(listed)) throw new Error('changelog.json: no releases');
  const before = order.indexOf(running);
  return listed.filter((r: Release): r is Release => {
    const place = order.indexOf(r?.commit);
    const text = Array.isArray(r?.changes) && r.changes.every((c) => typeof c?.en === 'string');
    return place >= 0 && place < before && typeof r.date === 'string' && text;
  });
}

/** Hides this release's notice until a newer one is out. */
export function hideUpdate(): void {
  hiddenHere = update.latest;
  try {
    if (update.latest) localStorage.setItem(HIDDEN, update.latest);
  } catch {
    // Hidden for this page only.
  }
  update.latest = null;
  update.releases = [];
}
