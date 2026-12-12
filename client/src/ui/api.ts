// The admin API, as admin/src/api.rs serves it: same-origin cookies, and the session's CSRF token on every
// state-changing request. Errors carry the HTTP status and the admin's body, whose code (admin/src/coded.rs) a view
// tells a lapsed login (401), a busy demo (409) or a failed check by, and `errorOf` says in the page's language.

import type { Features } from '../features.ts';

/** Marks the next demo start as the page's own (after time ran out), for the page after its reload. */
export const AUTO_START = 'easi-run:auto-start';

let csrf = '';

export function setCsrf(token: string): void {
  csrf = token;
}

type ApiError = Error & { status?: number; body?: Record<string, unknown> };

export async function api<T = unknown>(method: string, path: string, body?: unknown): Promise<T> {
  const sent = csrf;
  try {
    return await request<T>(method, path, body);
  } catch (e) {
    // A login in another tab gave this browser a new session, whose token this page lacks: taken, and asked once more.
    // A page that sent none (the first password's form, say) had no session to lose.
    if (method === 'GET' || sent === '' || statusOf(e) !== 403 || codeOf(e) !== 'forbidden') throw e;
    setCsrf((await request<Me>('GET', '/api/me')).csrf);
    if (csrf === sent) throw e;
    return request<T>(method, path, body);
  }
}

async function request<T>(method: string, path: string, body?: unknown): Promise<T> {
  const headers: Record<string, string> = {};
  // A file goes as its bytes (a picture pasted into a chat); anything else as JSON.
  const file = body instanceof Blob;
  if (file) headers['content-type'] = body.type || 'application/octet-stream';
  else if (body !== undefined) headers['content-type'] = 'application/json';
  if (method !== 'GET') headers['x-csrf-token'] = csrf;
  const response = await fetch(path, {
    method,
    headers,
    body: body === undefined ? null : file ? body : JSON.stringify(body),
    credentials: 'same-origin',
  });
  const data: unknown = await response.json().catch(() => ({}));
  if (!response.ok) {
    // The admin's English stays in the body, for agents and logs; the page says the code (see `errorOf`).
    throw Object.assign(new Error(`${method} ${path}: ${response.status}`), {
      status: response.status,
      body: (data !== null && typeof data === 'object' ? data : {}) as Record<string, unknown>,
    });
  }
  return data as T;
}

export const statusOf = (e: unknown): number | undefined => (e as ApiError).status;
export const bodyOf = (e: unknown): Record<string, unknown> => (e as ApiError).body ?? {};
/** The code a refusal or failure names (admin/src/coded.rs), if it names one. */
export const codeOf = (e: unknown): string | undefined => {
  const code = bodyOf(e).code;
  return typeof code === 'string' ? code : undefined;
};

/** What a refusal or failure says, before it is translated (see errors.ts): the message `key` its code names, with
 * the values it takes, and the message `fallback` for a code the page has no message for. Only a number or a text of
 * the body goes into the message, never the admin's English (`error`). */
export interface Told {
  key: string | null;
  params: Record<string, string | number>;
  fallback: string;
}

/** What `coded` (`{code, ...fields}`: an admin's refusal, or a failure inside an answer, a session's `failed` or a
 * saved session's `unsaved`) says, its fallback by `status`: a refusal (4xx), a failure (any other status, or none:
 * inside an answer), or, with `unreached`, a request that got no answer. */
export function toldBy(coded: unknown, status: number | undefined, unreached = false): Told {
  const body = coded !== null && typeof coded === 'object' ? (coded as Record<string, unknown>) : {};
  const params: Record<string, string | number> = {};
  for (const [name, value] of Object.entries(body)) {
    if (name !== 'error' && name !== 'code' && (typeof value === 'number' || typeof value === 'string')) params[name] = value;
  }
  const code = body.code;
  const key = typeof code === 'string' && /^[a-z0-9]+(-[a-z0-9]+)*$/.test(code) ? `errors.${code}` : null;
  const fallback = unreached
    ? 'errors.generic.network'
    : status !== undefined && status >= 400 && status < 500
      ? 'errors.generic.refused'
      : 'errors.generic.failed';
  return { key, params, fallback };
}

/**
 * The address the admin is set up for (`ADMIN_ORIGIN`), when it refused a request because this page is open at another
 * one (`https://127.0.0.1:9443` for `https://localhost:9443`, another tunnel port, the server's IP); null for any other
 * error. Only an `https://` origin is taken, as the page links to it.
 */
export function wrongOrigin(e: unknown): string | null {
  const { code, origin } = bodyOf(e);
  const valid = typeof origin === 'string' && /^https:\/\/[^/?#\\@\s]+$/.test(origin);
  return statusOf(e) === 403 && code === 'wrong-origin' && valid ? origin : null;
}

export interface Status {
  enrolled: boolean;
  /** A passkey is added and this address can have them: the login offers one. */
  passkey?: boolean;
  /** Set when this installation is the public demo. */
  demo?: DemoInfo | null;
}
export interface DemoInfo {
  sites: string[];
  seconds: number;
  /** The pages that may show the demo in a frame, and pick its demo (see `embed.ts`). */
  embedders: string[];
}
/** A demo visitor's turn: their session, the demo it shows, and the seconds left. */
export interface Visit {
  session: string;
  site: string;
  seconds_left: number;
}
/** The logged-in browser, as `GET /api/me` answers: its CSRF token and, for a demo visitor, their visit (null once over). */
interface Me {
  csrf: string;
  demo?: { visit: Visit | null } | null;
  /** The release this installation runs (the commit its installer named), none outside an installation. */
  release?: string | null;
  /** The frames a second a new session may ask for (`min` to `max`), and what it gets when it does not say. */
  fps?: Fps;
}
/** A new session's rates: while nobody watches (`idle`) and the most a person watching is sent (`watch`). */
export interface Fps {
  min: number;
  max: number;
  /** The most the unwatched rate may be, which the installation may hold below `max`. */
  idle_max: number;
  idle: number;
  watch: number;
  /** What a session with CDP starts with instead, when its start names no rate; an admin from before it had them says none. */
  cdp?: { idle: number; watch: number };
}
export const me = (): Promise<Me> => api<Me>('GET', '/api/me');
/** The demo visitor's visit as the admin has it now (a switch in another tab moves it), or null when it is over. */
export const currentVisit = async (): Promise<Visit | null> => (await me()).demo?.visit ?? null;
/**
 * Ends this browser's login: the request goes with the token, which is forgotten at once. A failed logout changes
 * nothing the page does next (it leaves or reloads either way), so it resolves all the same.
 */
export function logout(): Promise<void> {
  const sent = api('POST', '/api/logout').then(
    () => undefined,
    () => undefined,
  );
  setCsrf('');
  return sent;
}
export interface SessionInfo {
  /** The agents (token ids, `local`) the administrator let reach this run as it started, besides its owner. */
  agents?: string[];
  id: string;
  /** The ids it had before easi.run was restarted under it (admin/src/resume.rs): a link made then finds it by them. */
  was?: string[];
  url: string;
  devtools: boolean;
  /** The server's loopback port its Chrome's DevTools is published on, when it was started with CDP. */
  cdp_port?: number | null;
  features: Features;
  /** The proxy it browses from: its name when the session started, and its id (admin/src/egresses.rs). */
  egress?: string | null;
  egress_id?: string | null;
  /** The saved profile it started from (admin/src/profiles.rs). */
  profile?: { id: string; name: string } | null;
  /** Why it failed, `{code, error, ...}` (see errors.ts, `saidOf`): it stopped, or stopping it is to be retried. */
  failed?: Record<string, unknown> | null;
  /** What its agent asked a person for (admin/src/person.rs), while that is open; `since` in Unix milliseconds. */
  help?: Help | null;
  /** Its chat, while it has one (admin/src/chat.rs). */
  chat?: ChatInfo | null;
}
export interface ChatInfo {
  account: string;
  name: string;
  product: 'claude' | 'codex' | 'agy' | 'muse';
  /** Which chat of the session this is (admin/src/chat.rs, `Chat::shown`): a picture pasted names it. */
  opened: string;
  /** Whether it sees, and sends messages to, the other chats that collaborate (admin/src/collab.rs). */
  collaborate?: boolean;
}
/** An account chats run with; `session` is the one using it, if any. */
export interface ChatAccount {
  id: string;
  name: string;
  product: 'claude' | 'codex' | 'agy' | 'muse';
  sessions: string[];
}
export interface Help {
  reason: 'login' | 'captcha' | 'confirm' | 'other';
  message: string;
  since: number;
}
/** One thing that happened in a session (`GET /api/sessions/{id}/timeline`, admin/src/timeline.rs): by its `kind`. */
export interface TimelineEvent {
  /** Its own number; `seq` is the number of its last change (a refusal retried counts again). */
  id: number;
  seq: number;
  /** Milliseconds since the Unix epoch. */
  at: number;
  kind: 'call' | 'control' | 'watch' | 'ask' | 'file' | 'page' | 'session' | 'help' | 'tab';
  [field: string]: unknown;
}
/** A page of a session's timeline: the events after the number asked for, the next number, and the first one still kept. */
export interface TimelinePage {
  events: TimelineEvent[];
  next: number;
  first: number;
  started: number;
  /** Set for a session that stopped (kept for a while, see `GET /api/runs`). */
  stopped?: number;
  /** What the admin calls the session (its saved session's name, or its page), scrubbed as the events are. */
  label?: string;
}
/** A stopped session whose timeline is kept (`GET /api/runs`). */
export interface Run {
  id: string;
  label: string;
  /** The saved session it is a run of, by its id; null for a session that was not saved. */
  profile: string | null;
  started: number;
  stopped: number;
}
/** What became of the sessions that ran as easi.run was last restarted (admin/src/resume.rs): how many still wait to
 * start again, and the starts that failed, each with what its session was called and the refusal it got (`chat`: the
 * session did start again, and it is its chat that did not open). */
export interface Resumes {
  waiting: number;
  failed: { was: string; label: string; code: string; error: string; again: boolean; chat?: boolean }[];
}
/** One of the agent's file permissions: asked on the session's page, allowed, or refused. */
export type FileChoice = 'ask' | 'allow' | 'deny';
/** How sharp the replays recorded from now on are (`/api/replay-quality`). */
export interface ReplayQuality {
  scale: 50 | 75 | 100;
  quality: 'low' | 'medium' | 'high';
  /** The share of the whole disk replays and timelines may take, in percent. */
  disk_percent: number;
  /** What they take now, and the disk's size, in bytes: the admin's answer alone. */
  used?: number;
  disk?: number;
}

/** What an agent may do with files while it holds control (`GET` and `PUT /api/agent-files`): save what the browser
 * downloads, and send its own files into the browser. */
export interface AgentFiles {
  downloads: FileChoice;
  transfers: FileChoice;
}
/** An agent token as the admin lists it: never the token itself, which only its creation answers once. */
export interface TokenInfo {
  id: string;
  name: string;
  /** Unix seconds. */
  created: number;
  last_used: number | null;
  /** Revoked, but its revocation could not be written yet: refused all the same. */
  revoked: boolean;
  /** May start sessions with Developer tools. */
  devtools: boolean;
}

/**
 * The session a watch link opens: `#session=<id>` on the admin page (the agent API's `watch_url`), or null.
 */
export function linkedSession(hash: string): string | null {
  return /^#session=([0-9a-f]{12})$/.exec(hash)?.[1] ?? null;
}

/** Writes `text` to the person's clipboard: whether the browser allowed it. */
export async function copyText(text: string): Promise<boolean> {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    return false;
  }
}

/** Each language's and unit's size formatter, made once: making one costs some 40 times formatting with it, and a
 * transfer's progress formats every list entry on each update. */
const sizeFormats = new Map<string, Intl.NumberFormat>();

/** A size as a person reads it in `locale`: bytes, kB, MB or GB, in that language's way of writing them. */
export function formatSize(bytes: number, locale: string): string {
  // The unit is the largest one whose rounded figure is still under 1000, so 999 999 bytes read 1 MB, not 1,000 kB.
  const units = [['byte', 1, 0], ['kilobyte', 1e3, 0], ['megabyte', 1e6, 1], ['gigabyte', 1e9, 1]] as const;
  let at = 0;
  while (at < units.length - 1 && Number((bytes / units[at]![1]).toFixed(units[at]![2])) >= 1000) at++;
  const [unit, scale, digits] = units[at]!;
  const key = `${locale} ${unit}`;
  let formatter = sizeFormats.get(key);
  if (!formatter) sizeFormats.set(key, (formatter = new Intl.NumberFormat(locale, { style: 'unit', unit, unitDisplay: 'short', maximumFractionDigits: digits })));
  return formatter.format(bytes / scale);
}

/** A moment in Unix seconds as a person reads it in `locale`: its date and time, in this browser's time zone. */
export const formatTime = (seconds: number, locale: string): string => new Date(seconds * 1000).toLocaleString(locale);

/** What a refusal for too many attempts (429) says: its message's key, translated where it shows. */
export const TOO_MANY_ATTEMPTS = 'errors.too-many-attempts';
/** What a password check that failed says: its message's key, translated where it shows. */
export const NOT_YOUR_PASSWORD = 'errors.wrong-password';

type Area = 'localStorage' | 'sessionStorage';
/**
 * A per-browser convenience setting (this tab's alone in `sessionStorage`); storage may be unavailable, and then the
 * default applies.
 */
export function remembered(key: string, area: Area = 'localStorage'): string | null {
  try {
    return window[area].getItem(key);
  } catch {
    return null;
  }
}

/** Remembers `value` under `key`, or forgets it (null). */
export function remember(key: string, value: string | null, area: Area = 'localStorage'): void {
  try {
    if (value === null) window[area].removeItem(key);
    else window[area].setItem(key, value);
  } catch {
    // Not remembered; the setting still applies to this page.
  }
}
