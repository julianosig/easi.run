// The preview's example data and its scenarios: each one a state of the admin (a world) the mock backend answers from,
// the address the page opens at, and the clicks and typing that lead to the screen it shows (`steps`, which the page's
// preview runtime plays). Example data only: nothing here is real or reaches the client's build.

import { ALL_FEATURES } from '../src/features.ts';
import type { MessageParams } from '../src/i18n/keys.ts';
import type { AgentFiles, DemoInfo, ReplayQuality, Run, SessionInfo, TimelineEvent, TokenInfo } from '../src/ui/api.ts';
import type { ProfileList } from '../src/ui/profiles.ts';
import type { Proxy } from '../src/ui/proxies.ts';
import type { SecondStep } from '../src/ui/second.ts';

/** One click or entry the preview runtime plays on the page, once the element shows. */
export type Step =
  | { fill: string; value: string }
  /** An element by a selector that names no text (the page's language changes its text). */
  | { click: string }
  /** A button or link whose visible text or accessible name is the message `press` in the page's language. */
  | { press: keyof MessageParams; params?: Record<string, string> }
  | { wait: number };

/** How the passkey prompt (the browser's, which the preview stands in for) answers. */
export type PasskeyAnswer = 'ask' | 'ok' | 'cancel' | 'untrusted';

export interface SessionPreview extends SessionInfo {
  /** The example screen it streams (preview/frames/<frame>.png). */
  frame: 'travel' | 'signin';
}

/** What the stream does once a viewer connects. */
export interface StreamPlan {
  /** Who holds control when the viewer connects. */
  holder: 'agent' | 'you' | 'other';
  /** Never answers: the screen stays "Connecting…". */
  silent?: boolean;
  /** The first picture comes this long after the viewer says hello, as over a slow network. */
  firstPictureMs?: number;
  /** After this long the stream ends: `drop` as a failed network does, `close` as a session that stopped. */
  endAfterMs?: number;
  end?: 'drop' | 'close';
  /** Text the page copied, offered once the viewer holds control. */
  copied?: string;
  /** The page opens a file chooser once the viewer holds control. */
  fileRequest?: boolean;
}

export interface World {
  enrolled: boolean;
  loggedIn: boolean;
  /** How `POST /api/enroll` answers the first password: it sets it, the page is at another address, or it is not saved. */
  enroll: 'ok' | 'elsewhere' | 'failed';
  /** How `POST /api/login` answers a password (any password, unless it says `wrong` or `limit`). */
  login: 'ok' | 'wrong' | 'limited' | 'elsewhere';
  /** How `POST /api/login/code` answers a code (any code, unless it is 000000). */
  code: 'ok' | 'wrong' | 'again';
  passkey: PasskeyAnswer;
  /** The second step at sign-in, as Security shows it; the login asks for what is on, and offers a passkey once one is added. */
  security: SecondStep;
  sessions: SessionPreview[];
  /** The proxies, each with the address it was saved with (`proxy`, never listed); see `proxyCheck` in the mock. */
  egresses: ProxyPreview[];
  profiles: ProfileList;
  tokens: TokenInfo[];
  /** What agents may do with files, as the Agents page sets it. */
  agentFiles: AgentFiles;
  replayQuality: ReplayQuality;
  /** What happened in a session (one list for every session here), and the stopped sessions whose timelines are kept. */
  timeline: TimelineEvent[];
  runs: Run[];
  /** Whether its sessions have a replay recorded (the mock makes one up, see `replaySegment`). */
  replay: boolean;
  /** The administrator's webhook (admin/src/notify.rs), if set. */
  webhook: string | null;
  /** The accounts chats run with (admin/src/chat.rs). */
  chatAccounts: { id: string; name: string; product: 'claude' | 'codex' | 'agy' | 'muse' }[];
  /** What the session's agent asks the administrator now, oldest first (one list for every session here). */
  asks: { id: number; kind: 'download' | 'transfer'; name: string; size: number | null }[];
  stream: StreamPlan;
  demo: DemoInfo | null;
  /** How the demo's door answers a visitor. */
  door: 'ok' | 'full' | 'failed';
  /** Seconds a new demo visit has; it ends on the server too. */
  visitSeconds: number;
}

export interface ProxyPreview extends Pick<Proxy, 'id' | 'name' | 'timezone' | 'languages'> {
  /** The whole address, credentials included: how the mock checks it (a host with `slow` times out, `down` is
   * unreachable, `refuse` refuses, `web` is no proxy, `tls` fails TLS, `odd` answers unexpectedly, `busy` finds the server running other
   * checks (503), `broken` finds it unable to run one (502); a password `wrong` is refused as such; `fra`, `gru` and `tyo` exit in Germany, Brazil and Japan, anything else in the US). */
  proxy: string;
}

export interface Scenario {
  id: string;
  group: string;
  title: string;
  /** What to look at, or what to try, on the index. */
  note?: string;
  /** The address's fragment the page opens with (a watch link). */
  hash?: string;
  world: (w: World) => void;
  steps?: Step[];
}

const now = Math.floor(Date.UTC(2026, 9, 25, 9, 30) / 1000);
const hour = 3600;
const day = 24 * hour;

/** An agent's half hour on a flight search while nobody watched, as the admin's timeline keeps it. */
function timeline(): TimelineEvent[] {
  const steps: [number, TimelineEvent['kind'], Record<string, unknown>][] = [
    [0, 'session', { state: 'started', by: 'person' }],
    [5, 'watch', { watching: true }],
    [9, 'control', { to: 'person', reason: 'opened' }],
    [40, 'control', { to: 'agent', reason: 'gave' }],
    [44, 'watch', { watching: false }],
    [60, 'page', { title: 'Google' }],
    [62, 'call', { tool: 'get_window_state', outcome: 'ok', ms: 640, action: { looked: 'get_window_state' } }],
    [70, 'call', { tool: 'hotkey', outcome: 'ok', ms: 120, action: { keys: ['ctrl', 'l'] } }],
    [71, 'call', { tool: 'type_text', outcome: 'ok', ms: 380, action: { typed: 34 } }],
    [72, 'call', { tool: 'press_key', outcome: 'ok', ms: 90, action: { keys: ['enter'] } }],
    [75, 'page', { title: 'Wayfare – Flights from Lisbon' }],
    [80, 'call', { tool: 'get_window_state', outcome: 'ok', ms: 710, action: { looked: 'get_window_state' } }],
    [86, 'call', { tool: 'get_window_state', outcome: 'ok', ms: 690, action: { looked: 'get_window_state' } }],
    [95, 'call', { tool: 'run_steps', outcome: 'ok', ms: 2140, action: { steps: [{ tool: 'click', click: 'click', target: { role: 'combobox', name: 'To' } }, { tool: 'type_text', typed: 9 }, { tool: 'click', click: 'click', target: { role: 'button', name: 'Search' } }, { check: true }] } }],
    [101, 'page', { title: 'Wayfare – LIS → AMS, Thu 14 May' }],
    [110, 'call', { tool: 'click', outcome: 'error', ms: 3020, action: { click: 'click', target: { role: 'tab', name: 'Cheapest' } } }],
    [118, 'call', { tool: 'scroll', outcome: 'ok', ms: 240, action: { scroll: 'down' } }],
    [126, 'call', { tool: 'click', outcome: 'ok', ms: 410, action: { click: 'click' } }],
    [130, 'file', { file: 'offered', name: 'itinerary-LIS-AMS.pdf', size: 182_000 }],
    [130, 'ask', { ask: 1, for: 'download', name: 'itinerary-LIS-AMS.pdf', size: 182_000, state: 'waiting' }],
  ];
  const start = (now - 30 * 60) * 1000;
  return steps.map(([seconds, kind, fields], i) => ({ id: i + 1, seq: i + 1, at: start + seconds * 10_000, kind, ...fields }));
}
/** A session as the preview starts one: every feature on, the default stream, and no proxy, profile or failure. */
export function makeSession(fields: Pick<SessionPreview, 'id' | 'url'> & Partial<SessionPreview>): SessionPreview {
  return { devtools: false, features: { ...ALL_FEATURES }, egress: null, egress_id: null, profile: null, failed: null, frame: 'travel', ...fields };
}
export const TRAVEL = 'a1b2c3d4e5f6';
export const BANK = '0f9e8d7c6b5a';
export const DEMO_SESSION = 'de30de30de30';

/** The admin as most scenarios have it: set up, logged in, with sessions, profiles and tokens to show. */
export function baseWorld(): World {
  return {
    enrolled: true,
    loggedIn: true,
    enroll: 'ok',
    login: 'ok',
    code: 'ok',
    passkey: 'ask',
    security: {
      app: true,
      recovery_codes: 8,
      passkeys: [{ id: 'pk-macbook', created: now - 12 * day }],
      passkeys_possible: true,
    },
    sessions: [
      makeSession({ id: TRAVEL, url: 'https://wayfare.example/flights?from=LIS&to=AMS', profile: { id: 'p-personal', name: 'Personal' } }),
      makeSession({
        id: BANK,
        url: 'https://secure.lumenbank.example/sign-in/verify',
        devtools: true,
        cdp_port: 9222,
        egress: 'frankfurt',
        egress_id: 'e-frankfurt',
        frame: 'signin',
      }),
      makeSession({
        id: '5c6d7e8f9a0b',
        url: 'https://shop.example/checkout/shipping',
        features: { ...ALL_FEATURES, uploads: false, recording: false },
        egress: 'sao-paulo',
        egress_id: 'e-saopaulo',
        profile: { id: 'p-shopping', name: 'Shopping' },
      }),
      makeSession({ id: '9a8b7c6d5e4f', url: 'https://news.example/', failed: { code: 'server-failed', error: 'controller: the browser stopped responding' } }),
    ],
    egresses: [
      { id: 'e-frankfurt', name: 'frankfurt', proxy: 'http://ana:s3cret@fra.proxy.example:8080', timezone: 'Europe/Berlin', languages: ['de-DE', 'de'] },
      { id: 'e-saopaulo', name: 'sao-paulo', proxy: 'socks5://ana:s3cret@gru.proxy.example:1080', timezone: 'America/Sao_Paulo', languages: ['pt-BR', 'pt'] },
      { id: 'e-tokyo', name: 'tokyo', proxy: 'http://ana:s3cret@slow.tyo.proxy.example:3128', timezone: 'Asia/Tokyo', languages: ['ja-JP', 'ja'] },
    ],
    profiles: {
      unlocked: true,
      max: 8,
      profiles: [
        { id: 'p-personal', name: 'Personal', allowed: ['local', 't-laptop'], created: now - 40 * day, used: now - 2 * hour, size: 19_400_000, session: TRAVEL, unsaved: null, egress: null },
        { id: 'p-work', name: 'Work', allowed: [], created: now - 9 * day, used: now - 3 * day, size: 7_300_000, session: null, unsaved: null, egress: null },
        { id: 'p-shopping', name: 'Shopping', allowed: ['t-nightly'], created: now - 2 * day, used: null, size: null, session: '5c6d7e8f9a0b', unsaved: null, egress: null },
        { id: 'p-research', name: 'Research', allowed: ['t-nightly'], created: now - 20 * day, used: now - 5 * day, size: 12_800_000, session: null, unsaved: { code: 'save-failed', error: 'writing the saved session’s archive: no space left on device; it keeps its last save' }, egress: null },
      ],
    },
    tokens: [
      { id: 't-laptop', name: 'Claude Code on my laptop', created: now - 30 * day, last_used: now - 25 * 60, revoked: false, devtools: false },
      { id: 't-nightly', name: 'Nightly price checker', created: now - 6 * day, last_used: now - 7 * hour, revoked: false, devtools: true },
      { id: 't-old', name: 'Old CI runner', created: now - 90 * day, last_used: null, revoked: true, devtools: false },
    ],
    agentFiles: { downloads: 'ask', transfers: 'ask' },
    replayQuality: { scale: 75, quality: 'low', disk_percent: 10, used: 48_000_000, disk: 240_000_000_000 },
    webhook: null,
    chatAccounts: [],
    timeline: [],
    runs: [],
    replay: false,
    asks: [],
    stream: { holder: 'agent' },
    demo: null,
    door: 'ok',
    visitSeconds: 287,
  };
}

/** Logged out, with the second step as given (none by default: the password alone). */
const loggedOut = (w: World, app = false, passkey = false) => {
  w.loggedIn = false;
  w.security = { app, recovery_codes: app || passkey ? 8 : 0, passkeys: passkey ? [{ id: 'pk-macbook', created: now - 12 * day }] : [], passkeys_possible: true };
};
const notSetUp = (w: World) => {
  w.enrolled = false;
  loggedOut(w);
};
const password: Step[] = [{ fill: '#password', value: 'correct horse battery' }, { click: 'button[type=submit]' }];
const created: Step[] = [
  { fill: '#password', value: 'correct horse battery' },
  { fill: '#confirm', value: 'correct horse battery' },
  { click: 'button[type=submit]' },
];
const demo = (w: World) => {
  w.loggedIn = false;
  w.demo = { sites: ['takeover', 'drag', 'upload', 'download', 'sound', 'typing', 'clipboard'], seconds: 300, embedders: [] };
};
const watch = (id: string) => `#session=${id}`;

export const SCENARIOS: Scenario[] = [
  // First password.
  { id: 'first-password', group: 'First password', title: 'Create your password', note: 'Create any password of 12 characters or more.', world: notSetUp },
  { id: 'first-password-typing', group: 'First password', title: 'Typing: too short, not matching', world: notSetUp, steps: [{ fill: '#password', value: 'short pass' }, { fill: '#confirm', value: 'shirt' }] },
  { id: 'first-password-elsewhere', group: 'First password', title: 'Opened at another address', world: (w) => (notSetUp(w), (w.enroll = 'elsewhere')), steps: created },
  { id: 'first-password-failed', group: 'First password', title: 'The password could not be saved', world: (w) => (notSetUp(w), (w.enroll = 'failed')), steps: created },
  // The offer of a second step, right after.
  { id: 'protect', group: 'Protect your admin', title: 'The offer of a second step', world: notSetUp, steps: created },
  { id: 'protect-app', group: 'Protect your admin', title: 'Authenticator app: QR code', world: notSetUp, steps: [...created, { press: 'account.protect.app' }] },
  { id: 'protect-codes', group: 'Protect your admin', title: 'Recovery codes', note: 'Any 6 digits turn the app on.', world: notSetUp, steps: [...created, { press: 'account.protect.app' }, { fill: '#app-code', value: '492817' }] },
  { id: 'protect-passkey', group: 'Protect your admin', title: 'Adding a passkey: the browser’s prompt', note: 'The prompt is the preview’s stand-in for the browser’s own.', world: notSetUp, steps: [...created, { press: 'account.protect.passkey' }] },
  { id: 'protect-untrusted', group: 'Protect your admin', title: 'Passkey refused: certificate not trusted', world: (w) => (notSetUp(w), (w.passkey = 'untrusted')), steps: [...created, { press: 'account.protect.passkey' }] },
  { id: 'protect-cancelled', group: 'Protect your admin', title: 'Passkey prompt closed', world: (w) => (notSetUp(w), (w.passkey = 'cancel')), steps: [...created, { press: 'account.protect.passkey' }] },
  // Login.
  { id: 'login', group: 'Log in', title: 'Log in', note: 'Any password logs in; one with “wrong” is refused, one with “limit” rate-limited.', world: (w) => loggedOut(w) },
  { id: 'login-wrong', group: 'Log in', title: 'Wrong password', world: (w) => (loggedOut(w), (w.login = 'wrong')), steps: password },
  { id: 'login-limited', group: 'Log in', title: 'Too many attempts', world: (w) => (loggedOut(w), (w.login = 'limited')), steps: password },
  { id: 'login-elsewhere', group: 'Log in', title: 'Opened at another address', world: (w) => (loggedOut(w), (w.login = 'elsewhere')), steps: password },
  { id: 'login-passkey', group: 'Log in', title: 'With a passkey offered', world: (w) => loggedOut(w, false, true) },
  { id: 'login-passkey-prompt', group: 'Log in', title: 'Signing in with a passkey: the prompt', world: (w) => loggedOut(w, false, true), steps: [{ press: 'account.login.passkey' }] },
  // The second step.
  { id: 'code', group: 'Second step', title: 'Authenticator code', note: 'Any 6 digits sign in; 000000 is refused.', world: (w) => loggedOut(w, true, true), steps: password },
  { id: 'code-wrong', group: 'Second step', title: 'Wrong code', world: (w) => (loggedOut(w, true), (w.code = 'wrong')), steps: [...password, { fill: '#code', value: '123456' }, { click: 'button[type=submit]' }] },
  { id: 'code-expired', group: 'Second step', title: 'Took too long', world: (w) => (loggedOut(w, true), (w.code = 'again')), steps: [...password, { fill: '#code', value: '123456' }, { click: 'button[type=submit]' }] },
  { id: 'recovery', group: 'Second step', title: 'Recovery code', world: (w) => loggedOut(w, true, true), steps: [...password, { press: 'account.second.recovery.switch' }] },
  { id: 'passkey-first', group: 'Second step', title: 'Passkey only: confirm it’s you', world: (w) => loggedOut(w, false, true), steps: password },
  { id: 'passkey-prompt', group: 'Second step', title: 'Passkey: the prompt, asked by itself', world: (w) => loggedOut(w, false, true), steps: [...password] },
  { id: 'passkey-cancelled', group: 'Second step', title: 'Passkey: prompt closed', world: (w) => (loggedOut(w, false, true), (w.passkey = 'cancel')), steps: [...password] },
  { id: 'passkey-untrusted', group: 'Second step', title: 'Passkey: certificate not trusted', world: (w) => (loggedOut(w, true, true), (w.passkey = 'untrusted')), steps: [...password, { press: 'account.second.passkey.switch' }] },
  // The admin.
  { id: 'home', group: 'Home', title: 'The home: the last session watched', note: 'No page named: the session last watched in this browser while it runs, else one asking for you, else the first running. The sidebar’s Settings tab holds the pages.', world: () => {} },
  { id: 'update', group: 'Home', title: 'A newer release is out: the pill above the pages', note: 'The pill opens what changed and the command, in the screen’s place.', world: () => {} },
  {
    id: 'switch-slow',
    group: 'Home',
    title: 'Switching sessions over a slow network',
    note: 'Each session’s first picture takes 2.5 s here. Open one, then another, then the first again: it shows its last picture, dimmed, until the live one comes. The connection’s details in the bar say how long the first picture took.',
    world: (w) => (w.stream = { holder: 'agent', firstPictureMs: 2500 }),
  },
  { id: 'home-empty', group: 'Home', title: 'The home with nothing running: the form, in the screen’s place', world: (w) => (w.sessions = []) },
  { id: 'sessions', group: 'Admin', title: 'Sessions: running and saved, in the sidebar', note: 'Each running one opens beside it; a saved one opens the form that resumes it; New session opens the form. Hover an entry to close or delete it; the Settings tab opens the other pages.', world: () => {} },
  { id: 'sessions-new', group: 'Admin', title: 'Starting a session', world: () => {}, steps: [{ press: 'sessions.new' }] },
  { id: 'sessions-empty', group: 'Admin', title: 'Nothing yet', world: (w) => ((w.sessions = []), (w.profiles.profiles = []), (w.tokens = []), (w.egresses = [])) },
  { id: 'sessions-saved-only', group: 'Admin', title: 'One saved session, none running', world: (w) => ((w.sessions = []), (w.profiles.profiles = w.profiles.profiles.filter((p) => p.id === 'p-work'))) },
  { id: 'agents-empty', group: 'Admin', title: 'No agents yet', hash: '#agents', world: (w) => (w.tokens = []) },
  { id: 'sessions-removing', group: 'Admin', title: 'A saved session not fully deleted', note: 'The list also says a start left files behind.', world: (w) => { w.profiles.profiles[1]!.removing = true; w.profiles.leftovers = 2; w.profiles.profiles[2]!.unsaved = { code: 'save-not-durable', error: 'x' }; } },
  { id: 'sessions-locked', group: 'Admin', title: 'Saved sessions locked (after a passkey sign-in)', world: (w) => (w.profiles.unlocked = false) },
  { id: 'profile-agents', group: 'Admin', title: 'A saved session’s agents', world: () => {}, steps: [{ click: 'aside button[title="Work"]' }] },
  { id: 'agents', group: 'Admin', title: 'Agent tokens', hash: '#agents', world: () => {} },
  { id: 'token-created', group: 'Admin', title: 'A token just created', hash: '#agents', world: () => {}, steps: [{ press: 'agents.new' }, { fill: '#token-name', value: 'Research agent' }, { press: 'agents.create.submit' }] },
  { id: 'proxies', group: 'Proxies', title: 'Proxies', note: 'Each is checked as the page opens, one after another; tokyo times out.', hash: '#proxies', world: () => {} },
  { id: 'proxies-empty', group: 'Proxies', title: 'No proxies yet', hash: '#proxies', world: (w) => (w.egresses = []) },
  { id: 'proxy-add', group: 'Proxies', title: 'Adding a proxy', note: 'Try http://ana:pw@gru.example:8080 (Brazil). A host with “slow”, “down”, “refuse”, “web”, “tls” or “odd”, or the password “wrong”, fails its test; one with “busy” finds the server busy, “broken” unable to check.', hash: '#proxies', world: () => {}, steps: [{ press: 'proxies.add' }] },
  { id: 'proxy-connected', group: 'Proxies', title: 'A proxy connected', hash: '#proxies', world: () => {}, steps: [{ press: 'proxies.add' }, { fill: '#proxy-name', value: 'rio' }, { fill: '#proxy-address', value: 'http://ana:pw@gru2.proxy.example:8080' }, { press: 'proxies.connect' }] },
  { id: 'proxy-refused', group: 'Proxies', title: 'A proxy that fails to connect', hash: '#proxies', world: () => {}, steps: [{ press: 'proxies.add' }, { fill: '#proxy-name', value: 'office' }, { fill: '#proxy-address', value: 'http://ana:wrong@fra2.proxy.example:8080' }, { press: 'proxies.connect' }] },
  { id: 'proxy-edit', group: 'Proxies', title: 'Editing a proxy', hash: '#proxies', world: () => {}, steps: [{ press: 'proxies.proxy.edit', params: { name: 'frankfurt' } }] },
  { id: 'proxy-session', group: 'Proxies', title: 'Starting a session through a proxy', note: 'Turn on Use proxy and pick tokyo: its check times out.', world: () => {}, steps: [{ press: 'sessions.new' }, { wait: 300 }] },
  { id: 'proxy-many', group: 'Proxies', title: 'Many proxies: finding one by its name', note: 'New session, then Use proxy: type part of a name, or move with the arrows.', world: (w) => (w.egresses = [...w.egresses, ...['amsterdam', 'berlin', 'chicago', 'dallas', 'dubai', 'lisbon', 'london', 'madrid', 'miami', 'paris', 'seoul', 'sydney'].map((name) => ({ id: `e-${name}`, name, proxy: `http://ana:s3cret@${name}.proxy.example:8080`, timezone: 'UTC', languages: ['en-US', 'en'] }))]) },
  { id: 'security', group: 'Security', title: 'Second step on', hash: '#security', world: () => {} },
  { id: 'security-off', group: 'Security', title: 'Password alone', hash: '#security', world: (w) => (w.security = { app: false, recovery_codes: 0, passkeys: [], passkeys_possible: true }) },
  { id: 'security-ip', group: 'Security', title: 'At an IP address (no passkeys)', hash: '#security', world: (w) => (w.security = { app: true, recovery_codes: 1, passkeys: [], passkeys_possible: false }) },
  { id: 'security-replace', group: 'Security', title: 'Replacing the app', hash: '#security', world: () => {}, steps: [{ press: 'security.app.replace' }] },
  { id: 'security-confirm', group: 'Security', title: 'Asking for the password', note: 'Any password confirms; “wrong” is refused.', hash: '#security', world: () => {}, steps: [{ press: 'security.app.turnOff' }] },
  // The session screen.
  { id: 'session', group: 'Browser session', title: 'Watching (the agent may act)', note: 'Take control, Give back, Record and Volume work against the mock.', hash: watch(TRAVEL), world: () => {} },
  { id: 'session-control', group: 'Browser session', title: 'You hold control', hash: watch(BANK), world: (w) => (w.stream = { holder: 'you' }) },
  { id: 'session-other', group: 'Browser session', title: 'Another viewer holds control', hash: watch(TRAVEL), world: (w) => (w.stream = { holder: 'other' }) },
  { id: 'session-chat-first', group: 'Browser session', title: 'A first chat, no accounts yet', note: 'The chat button in the bar opens adding an account.', hash: watch(TRAVEL), world: (w) => void (w.chatAccounts = []) },
  {
    id: 'session-chat',
    group: 'Browser session',
    title: 'A chat over the screen',
    note: 'The chat button in the bar: pick an account, or add one; the terminal only echoes here.',
    hash: watch(TRAVEL),
    world: (w) => {
      w.chatAccounts = [
        { id: 'c0de000000000001', name: 'xpto', product: 'codex' },
        { id: 'c0de000000000002', name: 'xyz', product: 'codex' },
        { id: 'c0de000000000003', name: 'work', product: 'claude' },
        { id: 'c0de000000000004', name: 'labs', product: 'agy' },
        { id: 'c0de000000000005', name: 'meta', product: 'muse' },
      ];
    },
  },
  {
    id: 'session-chat-running',
    group: 'Browser session',
    title: 'A chat already running',
    note: 'Reload: the chat comes back open or closed, where and as large as it was left, with the same transparency. Its header switches it to the other account.',
    hash: watch(TRAVEL),
    world: (w) => {
      w.chatAccounts = [
        { id: 'c0de000000000001', name: 'xpto', product: 'codex' },
        { id: 'c0de000000000003', name: 'work', product: 'claude' },
      ];
      for (const session of w.sessions) session.chat = { account: 'c0de000000000001', name: 'xpto', product: 'codex', opened: '00000000000000c1' };
    },
  },
  {
    id: 'session-help',
    group: 'Browser session',
    title: 'The agent asks for you',
    note: 'The agent needs a login: Take control, then Done gives it back; or Skip, and the agent goes on without you.',
    hash: watch(TRAVEL),
    world: (w) => {
      const s = w.sessions.find((x) => x.id === TRAVEL)!;
      s.help = { reason: 'login', message: 'The CAPTCHA is solved. A login is still missing: sign in to Wayfare in this tab so I can go on to the bookings page and to the account in the first tab. Then give control back; do not send passwords over the chat.', since: Date.now() - 4 * 60_000 };
    },
  },
  {
    id: 'sessions-help',
    group: 'Admin',
    title: 'A session whose agent asks for you',
    world: (w) => {
      const s = w.sessions.find((x) => x.id === TRAVEL)!;
      s.help = { reason: 'captcha', message: '', since: Date.now() - 2 * 60_000 };
    },
  },
  { id: 'settings', group: 'Admin', title: 'Settings', hash: '#settings', world: () => {} },
  { id: 'settings-webhook', group: 'Admin', title: 'Settings: a webhook set', note: 'Send a test, Change and Remove work against the mock.', hash: '#settings', world: (w) => (w.webhook = 'https://hooks.slack.com/services/T000/B000/XXXX') },
  { id: 'session-gone', group: 'Browser session', title: 'A link to a session that no longer runs', note: 'Opens the sessions: a saved one is resumed from there.', hash: watch('ffffffffffff'), world: () => {} },
  {
    id: 'session-timeline',
    group: 'Browser session',
    title: 'Coming back to a session the agent worked in',
    note: 'The timeline and replay open at the first new event, with what is new since you left summed up; the badge counts the agent’s new actions once it is closed.',
    hash: watch(TRAVEL),
    world: (w) => {
      w.timeline = timeline();
      w.replay = true;
    },
  },
  {
    id: 'session-timeline-unrecorded',
    group: 'Browser session',
    title: 'Coming back to a session that records no replay',
    note: 'Started with recording off: the events take the whole window.',
    hash: watch(TRAVEL),
    world: (w) => {
      w.timeline = timeline();
      w.replay = false;
    },
  },
  {
    id: 'replays',
    group: 'Admin',
    title: 'Replays: by session, over several days',
    note: 'A saved session’s runs under its name, newest first; the dates narrow them, and show only because the replays are of more than one day. What happened opens a run’s timeline and replay over the page.',
    hash: '#replays',
    world: (w) => {
      w.timeline = timeline();
      w.replay = true;
      const run = (id: string, label: string, profile: string | null, ago: number, lasted: number) => ({ id, label, profile, started: (now - ago) * 1000, stopped: (now - ago + lasted) * 1000 });
      w.runs = [
        run('c0ffee00c0de', 'Personal', 'p-personal', 3 * hour, 40 * 60),
        run('c0ffee00c0d0', 'https://shop.example/checkout/shipping', null, 5 * hour, 12 * 60),
        run('c0ffee00c0d1', 'Personal', 'p-personal', day + 2 * hour, 2 * hour),
        run('c0ffee00c0d2', 'Work', 'p-work', day + 6 * hour, 25 * 60),
        run('c0ffee00c0d3', 'Personal', 'p-personal', 3 * day, 26 * hour),
        run('c0ffee00c0d4', 'Work', 'p-work', 6 * day, 55 * 60),
        // Kept before archives said which saved session a run was of: with the runs called the same.
        run('c0ffee00c0d5', 'Work', null, 8 * day, 30 * 60),
        run('c0ffee00c0d6', 'Research', null, 9 * day, 45 * 60),
        run('c0ffee00c0d7', 'Research', null, 10 * day, 20 * 60),
      ];
    },
  },
  {
    id: 'replays-one-day',
    group: 'Admin',
    title: 'Replays of one day: no dates to choose',
    hash: '#replays',
    world: (w) => {
      w.timeline = timeline();
      w.replay = true;
      w.runs = [{ id: 'c0ffee00c0de', label: 'https://shop.example/checkout/shipping', profile: null, started: (now - 3 * hour) * 1000, stopped: (now - 2 * hour) * 1000 }];
    },
  },
  { id: 'replays-empty', group: 'Admin', title: 'No replay yet', hash: '#replays', world: () => {} },
  {
    id: 'session-asks',
    group: 'Browser session',
    title: 'The agent asks to send three files',
    note: 'Allow and Deny answer the first; Allow all answers the three.',
    hash: watch(TRAVEL),
    world: (w) =>
      (w.asks = [
        { id: 1, kind: 'transfer', name: 'boarding-pass.pdf', size: 182_000 },
        { id: 2, kind: 'transfer', name: 'passport.jpg', size: 1_400_000 },
        { id: 3, kind: 'transfer', name: 'visa.png', size: 640_000 },
      ]),
  },
  { id: 'session-offers', group: 'Browser session', title: 'The page copied text and asks for files', hash: watch(TRAVEL), world: (w) => (w.stream = { holder: 'you', copied: 'LIS → AMS, Thu 14 May, €112', fileRequest: true }) },
  { id: 'session-recording', group: 'Browser session', title: 'Recording', hash: watch(BANK), world: (w) => (w.stream = { holder: 'you' }), steps: [{ press: 'session.record.open' }, { wait: 300 }, { press: 'session.record.start' }] },
  { id: 'session-connecting', group: 'Browser session', title: 'Connecting', hash: watch(TRAVEL), world: (w) => (w.stream = { holder: 'agent', silent: true }) },
  { id: 'session-lost', group: 'Browser session', title: 'Connection lost', note: 'The stream drops 3 seconds in.', hash: watch(TRAVEL), world: (w) => (w.stream = { holder: 'you', endAfterMs: 3000, end: 'drop' }) },
  { id: 'session-ended', group: 'Browser session', title: 'Session ended', note: 'The session stops 3 seconds in.', hash: watch(BANK), world: (w) => (w.stream = { holder: 'agent', endAfterMs: 3000, end: 'close' }) },
  // The public demo.
  { id: 'demo', group: 'Public demo', title: 'A visit', world: demo },
  { id: 'demo-waiting', group: 'Public demo', title: 'Every browser in use', world: (w) => (demo(w), (w.door = 'full')) },
  { id: 'demo-failed', group: 'Public demo', title: 'The visit could not start', world: (w) => (demo(w), (w.door = 'failed')) },
  { id: 'demo-over', group: 'Public demo', title: 'Time’s up', note: 'The visit ends 8 seconds in.', world: (w) => (demo(w), (w.visitSeconds = 8)) },
];

export const DEFAULT_SCENARIO = 'login';
