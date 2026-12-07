// The logged-in admin's pages, each at its own fragment of the address, so a link opens it and the browser's Back and
// Forward move between them: `#replays`, `#agents`, `#settings` (and each of its parts, `#settings/<part>`), `#proxies`, `#security`, and one session at its watch
// link (`#session=<id>`, see `linkedSession`). The sessions are the sidebar's (SessionList), beside every view. An empty or unknown fragment is the home, which App opens
// as a session (the last one watched here, while it runs) or, with none running, as the form that starts one.

import { linkedSession } from './api.ts';

// In the sidebar's order: what happened, who acts, where they browse from, who gets in, then the rest.
export const PAGES = ['replays', 'agents', 'proxies', 'security', 'settings'] as const;
/** The settings page's parts, each a page of its own under it (`#settings/files` and so on; `#settings` is the first). */
export const SETTINGS = ['files', 'replay', 'notifications'] as const;
export type SettingsPart = (typeof SETTINGS)[number];
export type Page = (typeof PAGES)[number];
export type Route = { page: Page } | { page: 'session'; id: string } | { page: 'home' };

/** The page a fragment names; the home for any fragment that names none. */
export function routeOf(hash: string): Route {
  const id = linkedSession(hash);
  if (id) return { page: 'session', id };
  const name = hash.slice(1);
  if (name.startsWith('settings/')) return settingsPartOf(hash) === name.slice('settings/'.length) ? { page: 'settings' } : { page: 'home' };
  return (PAGES as readonly string[]).includes(name) ? { page: name as Page } : { page: 'home' };
}

/** The part of the settings a fragment names: `#settings/<part>`, the first for any other. */
export function settingsPartOf(hash: string): SettingsPart {
  const part = hash.slice('#settings/'.length);
  return hash.startsWith('#settings/') && (SETTINGS as readonly string[]).includes(part) ? (part as SettingsPart) : SETTINGS[0];
}

// Whether the next session opened is opened from a session's sidebar (a plain click on one of its links), which the
// page that shows sessions asks once as it opens one: only then does a session start with its bar away (see `Dash`).
// A link, the browser's Back, or a session that started again under another id, open one as ever.
let sidebar = false;
/** A session's sidebar link was chosen, to open in this tab. */
export const fromSidebar = (): void => {
  sidebar = true;
};
/** Whether a sidebar link was chosen since this was last asked. */
export function tookSidebar(): boolean {
  const took = sidebar;
  sidebar = false;
  return took;
}

/** The fragment that opens `route`. */
export function hashOf(route: Route): string {
  return route.page === 'session' ? `#session=${route.id}` : route.page === 'home' ? '#' : `#${route.page}`;
}
