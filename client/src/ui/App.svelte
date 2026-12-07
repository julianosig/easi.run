<script lang="ts">
  import { closeDialogs } from './ui.ts';
  // The admin page's views: the administrator's (create the password, then the offer of a second step at sign-in;
  // log in; then its pages, each at its own address: see route.ts) or, in the public demo, the visitor's (the door, their visit, its end).
  import { type Said, t } from '../i18n/index.svelte.ts';
  import Bar from './Bar.svelte';
  import Door from './Door.svelte';
  import End from './End.svelte';
  import Loading from './Loading.svelte';
  import { hashOf, type Page, type Route, routeOf, tookSidebar } from './route.ts';
  import Session from './Session.svelte';
  import StartHome from './StartHome.svelte';
  import { forgetListed } from './listed.ts';
  import { api, type DemoInfo, logout, me, remember, remembered, type SessionInfo, setCsrf, type Status, type Visit } from './api.ts';
  import { errorOf } from './errors.ts';

  type View =
    | { kind: 'loading' }
    | { kind: 'failed'; why: Said }
    | { kind: 'enroll' }
    /** The password just created, which adding a passkey asks for: kept in memory, for this screen only. */
    | { kind: 'protect'; password: string }
    | { kind: 'login'; passkey: boolean }
    | { kind: 'page'; page: Page }
    | { kind: 'session'; id: string }
    /** The home being worked out: the session it opens, or the form when none runs. */
    | { kind: 'home' }
    /** The home with no session running: the sidebar, and the form that starts one. */
    | { kind: 'start' }
    | { kind: 'door'; demo: DemoInfo }
    | { kind: 'visit'; visit: Visit; demo: DemoInfo }
    | { kind: 'end'; why: 'over' | 'lost' | 'left' | 'moved'; seconds: number };

  /** The page's language, loading: the loading state (no words but for screen readers) stays until it is in. */
  let { language }: { language: Promise<void> } = $props();
  let view: View = $state({ kind: 'loading' });
  /** The administrator's views (see views.ts), asked for once. */
  let views: ReturnType<typeof loadViews> | undefined;
  const loadViews = () => import('./views.ts');
  const adminViews = () => (views ??= loadViews());
  /** The session last watched in this browser, which the home opens again while it runs. */
  const LAST = 'last-session';
  /** The administrator's view once logged in: the page the address names (an agent's `watch_url` names a session),
   * or for the home (no page named), the one it works out (see `openHome`). */
  const home = (): View => {
    const route = routeOf(location.hash);
    if (route.page === 'session') return { kind: 'session', id: route.id };
    if (route.page === 'home') {
      void openHome();
      return { kind: 'home' };
    }
    return { kind: 'page', page: route.page };
  };
  /**
   * The home: the session last watched here while it still runs, else one whose agent asks for a person, else the
   * first running one (the admin lists them in no order of age); with none running, the form that starts one. A list
   * that cannot be read shows the form, whose sidebar says why (or asks for the login).
   */
  async function openHome(): Promise<void> {
    const from = location.hash;
    let sessions: SessionInfo[];
    try {
      sessions = (await api<{ sessions: SessionInfo[] }>('GET', '/api/sessions')).sessions;
    } catch {
      // The sidebar beside the form reads it again, and says why or asks for the login.
      if (view.kind === 'home' && location.hash === from) view = { kind: 'start' };
      return;
    }
    // Moved on meanwhile (a link, Back): that view stands.
    if (view.kind !== 'home' || location.hash !== from) return;
    const running = sessions.filter((s) => !s.failed);
    const last = remembered(LAST);
    const pick = running.find((s) => s.id === last || (last !== null && s.was?.includes(last))) ?? running.find((s) => s.help) ?? running[0];
    if (pick) go({ page: 'session', id: pick.id }, true);
    else view = { kind: 'start' };
  }
  // Each session opened is the one the home opens next.
  $effect(() => {
    if (view.kind === 'session') remember(LAST, view.id);
  });
  /** The session shown, which a hash change leaving it lets end a recording whole first, as its Sessions button does. */
  let shown: { leave(): Promise<void> } | undefined = $state();
  /** Whether the session shown was opened from another session's page (its sidebar): its bar then starts away, the
   * screen alone, as the person left the last one. */
  let between = $state(false);
  /** How many times the open page was opened again from the sidebar: each starts it afresh. */
  let reopened = $state(0);
  // A link to a page opened in this tab while logged in (the sidebar's, a watch link), or the browser's Back and Forward.
  $effect(() => {
    const opened = async () => {
      // Asked before anything is waited for: a second choice made meanwhile is its own handler's.
      const chosen = tookSidebar();
      // What the sidebar opened over the view (a dialog, a replay) goes with it, as choosing in the sidebar does.
      closeDialogs();
      const next = home();
      if (view.kind === 'session' && (next.kind !== 'session' || next.id !== view.id)) await shown?.leave();
      // The hash read again: it may have moved on while the recording ended.
      if (view.kind === 'page' || view.kind === 'session' || view.kind === 'home' || view.kind === 'start') view = home();
      between = chosen && view.kind === 'session';
    };
    addEventListener('hashchange', opened);
    return () => removeEventListener('hashchange', opened);
  });
  /**
   * Opens `route` as a new entry of the history (the browser's Back returns), or in place of the current one (a
   * closed session's, which Back must not reopen).
   */
  function go(route: Route, replace = false): void {
    const hash = hashOf(route);
    if (!replace && location.hash !== hash) {
      // The hash change shows it (see above).
      location.hash = hash;
      return;
    }
    if (location.hash !== hash) history.replaceState(null, '', hash);
    view = home();
  }
  /**
   * Leaves a session for the login (which keeps the link, so that logging in again reopens the session it names), or
   * for the home (its Back to sessions, or once it closed or ended): the next running session, or the form when none
   * runs. A closed one's address is replaced, so Back does not reopen it.
   */
  function fromSession(to: 'login' | 'sessions' | 'closed' | 'end'): void {
    if (to === 'login') toLogin();
    else go({ page: 'home' }, to === 'closed');
  }

  /** The login, offering a passkey when one is added (the status says so). */
  async function toLogin(): Promise<void> {
    forgetListed();
    const from = view;
    const status = await api<Status>('GET', '/api/status').catch(() => null);
    // Unless the page moved on meanwhile (a password set in this tab goes on to the second step it offers).
    if (view === from) view = { kind: 'login', passkey: status?.passkey === true };
  }

  async function start() {
    try {
      // Asked at once: who this browser is (or that it is no one yet), for the administrator's views, and what the admin is.
      const asked = me();
      asked.catch(() => undefined);
      const status = await api<Status>('GET', '/api/status');
      // The administrator's views load while the page's language may still be loading.
      if (!status.demo) void adminViews();
      await language;
      // A demo visitor's page goes through the door: its login gives back a visit still under way, when that visit's
      // browser speaks this page's language, or starts one that does in place of it.
      if (status.demo) {
        view = { kind: 'door', demo: status.demo };
        return;
      }
      if (!status.enrolled) {
        view = { kind: 'enroll' };
        return;
      }
      try {
        setCsrf((await asked).csrf);
        view = home();
      } catch {
        view = { kind: 'login', passkey: status.passkey === true };
      }
    } catch (e) {
      await language;
      view = { kind: 'failed', why: errorOf(e) };
    }
  }
  start();

  async function signOut() {
    await logout();
    location.reload();
  }
</script>

{#if view.kind === 'visit'}
  {@const { visit, demo } = view}
  {#key visit.session}
    <Session
      id={visit.session}
      demoLeft={visit.seconds_left}
      demoSite={visit.site}
      demoSites={demo.sites}
      demoSeconds={demo.seconds}
      demoEmbedders={demo.embedders}
      onExit={(to) => (view = { kind: 'end', why: to === 'lost' || to === 'left' || to === 'moved' ? to : 'over', seconds: demo.seconds })}
      onSwitch={(next) => (view = { kind: 'visit', visit: next, demo })}
    />
  {/key}
{:else if view.kind === 'session'}
  {@const id = view.id}
  {#key id}
    <Session bind:this={shown} {id} barAway={between} onExit={(to) => fromSession(to === 'login' || to === 'closed' || to === 'sessions' ? to : 'end')} />
  {/key}
{:else if view.kind === 'start'}
  <StartHome onLogin={toLogin} onLogout={signOut} />
{:else if view.kind === 'end'}
  <End why={view.why} seconds={view.seconds} />
{:else if view.kind === 'page'}
  {@const page = view.page}
  {#await adminViews() then A}
    <A.Shell {page} onLogin={toLogin} onLogout={signOut} onReopen={() => reopened++}>
      {#key reopened}
      {#if page === 'replays'}
        <A.Replays onLogin={toLogin} />
      {:else if page === 'agents'}
        <A.Tokens onLogin={toLogin} />
      {:else if page === 'settings'}
        <A.Settings onLogin={toLogin} />
      {:else if page === 'proxies'}
        <A.Proxies onLogin={toLogin} />
      {:else}
        <A.Security onLogin={toLogin} />
      {/if}
      {/key}
    </A.Shell>
  {:catch why}
    <p class="mt-16 text-center font-semibold text-bad">{errorOf(why)()}</p>
  {/await}
{:else}
  <div class="px-4 pb-12 pt-3">
    <!-- The demo door's bar; the screens before a login (create the password, the second
         step it offers, log in) span the window over this padding and carry the mark themselves (see Gate). -->
    {#if view.kind === 'door'}
      <Bar />
    {/if}
    {#if view.kind === 'loading' || view.kind === 'home'}
      <Loading said={t('account.loading')} />
    {:else if view.kind === 'failed'}
      <p class="mt-16 text-center font-semibold text-bad">{view.why()}</p>
    {:else if view.kind === 'enroll' || view.kind === 'protect' || view.kind === 'login'}
      {@const before = view}
      {#await adminViews() then A}
        {#if before.kind === 'enroll'}
          <A.Enroll onDone={(password) => (view = { kind: 'protect', password })} onLogin={toLogin} />
        {:else if before.kind === 'protect'}
          <A.Protect password={before.password} onDone={() => (view = home())} />
        {:else}
          <A.Login passkey={before.passkey} onDone={() => (view = home())} />
        {/if}
      {:catch why}
        <p class="mt-16 text-center font-semibold text-bad">{errorOf(why)()}</p>
      {/await}
    {:else if view.kind === 'door'}
      {@const demo = view.demo}
      <Door {demo} onVisit={(visit) => (view = { kind: 'visit', visit, demo })} />
    {/if}
  </div>
{/if}
