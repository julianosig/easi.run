<script lang="ts">
  // The admin's sidebar, beside every view once logged in (a session, a page, the form that starts one). Its body is the
  // sessions, for moving between them: the running ones (the open one marked, each opening in its place), then the saved
  // ones not running, each opening the dialog that resumes it (or, while they are locked, the password that unlocks
  // them); New session, above them, starts a new one. At its foot, always in reach: the admin's pages (the open one
  // marked), each opening beside it, then the language, the look and Log out. Expanded it takes some 15% of the window,
  // collapsed a rail of icons (the sessions' initials, each one's dot its state); either way the screen fits beside it,
  // never under it. Whether it is collapsed is this browser's convenience, for every view here.
  import { api, remember, remembered, type Run, type SessionInfo, type TokenInfo } from './api.ts';
  import Replay from './Replay.svelte';
  import { replaying as shown } from './replaying.svelte.ts';
  import { followLists } from './updates.ts';
  import { type Said, t } from '../i18n/index.svelte.ts';
  import Icon from './Icon.svelte';
  import Mark from './Mark.svelte';
  import Wordmark from './Wordmark.svelte';
  import { ICONS } from './icons.ts';
  import { fromSidebar, hashOf, PAGES, type Page } from './route.ts';
  import { PAGE_ICONS } from './admin.ts';
  import LanguagePicker from './LanguagePicker.svelte';
  import ThemePicker from './ThemePicker.svelte';
  import { closeDialogs, focusRing } from './ui.ts';
  import { tip } from './tip.ts';
  import { checkForUpdate, update } from './update.svelte.ts';
  import UpdateNotice from './UpdateNotice.svelte';
  import Dialog from './Dialog.svelte';
  import type { ProfileInfo, ProfileList } from './profiles.ts';
  import type { Proxy, ProxyList } from './proxies.ts';
  import { requests } from './requests.svelte.ts';
  import StartSession from './StartSession.svelte';
  import Resumes from './Resumes.svelte';
  import Unlock from './Unlock.svelte';
  import { initials, lastListing, nameOf, rememberListing } from './listed.ts';
  import { forgetPicture } from './pictures.ts';
  import { prefetchOn } from './prefetch.ts';

  let {
    id = null,
    at = null,
    startOpen = false,
    side = $bindable(0),
    onLogin,
    onLogout,
    onReopen,
    onCloseOpen,
  }: {
    /** The session shown beside it, if one is. */
    id?: string | null;
    /** The page shown beside it, if one is. */
    at?: Page | null;
    /** Opens the form that starts a session as soon as the lists it needs are read (the home with none running). */
    startOpen?: boolean;
    /** How much of the window's left it takes from the screen, in pixels. */
    side?: number;
    onLogin: () => void;
    onLogout: () => void;
    /** The open page's link chosen again: the page from its start. */
    onReopen?: () => void;
    /** Stops the session shown beside it, as its own bar does: a recording under way ends whole first. */
    onCloseOpen?: () => void;
  } = $props();

  const KEY = 'session-list';
  const RAIL = 48;

  // Open unless this browser collapsed it, and collapsed to start with on a narrow screen (a phone's), where open it
  // would leave the screen beside it too little room.
  let expanded = $state(remembered(KEY) !== 'collapsed' && matchMedia('(min-width: 768px)').matches);
  let width = $state(0);
  // What the sidebar of the session left a moment ago read, until this one has read it again: the list is there at
  // once, the open session marked in it, instead of gone for as long as the reading takes.
  const before = lastListing();
  let sessions: SessionInfo[] = $state(before?.sessions ?? []);
  let profiles: ProfileList | null = $state(before?.profiles ?? null);
  let tokens: TokenInfo[] | null = $state(before?.tokens ?? null);
  let egresses: Proxy[] = $state(before?.egresses ?? []);
  // Whether this sidebar has read the list itself. What the last one read is for showing: starting a session, or
  // resuming one, waits for what is so now (who a saved session allows may have changed meanwhile, and its dialog
  // would send back what it was shown).
  let fresh = $state(false);
  /** Why the list could not be read (cleared once it is), and why a saved session made here did not start. */
  let error: Said | null = $state(null);
  let unstarted: Said | null = $state(null);
  let starter: StartSession | undefined = $state();
  /** The password asked to unlock the saved sessions (after a passkey's sign-in). */
  let unlocking = $state(false);
  /** What a newer release changed, and how to update to it, in the screen's place. */
  let updating = $state(false);
  // At each view it shows beside, in case an earlier look could not reach easi.run (it looks once a page otherwise).
  $effect(() => {
    void [id, at];
    checkForUpdate();
  });
  /** What the start form shows while it is open: `new`, or the id of the saved session it resumes (see StartSession). */
  let starting: string | null = $state(null);

  $effect(() => {
    side = expanded ? width : RAIL;
  });

  const page = requests(() => onLogin());
  /** Whether this sidebar is on the page: an answer that comes after it went (to another session) changes nothing,
   * the listing the next one reads included. */
  let mounted = true;
  $effect(() => () => (mounted = false));
  const failed = (e: unknown) => page.fail(e, (said) => (error = said));
  /** As the sessions page asks for them: what runs, the saved sessions, and what their dialog needs. */
  async function load(): Promise<void> {
    try {
      const asked = performance.now();
      const answers = await page.latest(() =>
        Promise.all([
          api<{ sessions: SessionInfo[] }>('GET', '/api/sessions'),
          api<ProfileList>('GET', '/api/profiles'),
          api<{ tokens: TokenInfo[] }>('GET', '/api/tokens'),
          api<ProxyList>('GET', '/api/egresses'),
        ]),
      );
      if (!answers || !mounted) return;
      const [listed, saved, agents, proxies] = answers;
      [sessions, profiles, tokens, egresses] = [listed.sessions, saved, agents.tokens, proxies.egresses];
      rememberListing({ sessions: listed.sessions, profiles: saved, tokens: agents.tokens, egresses: proxies.egresses }, asked);
      fresh = true;
      error = null;
    } catch (e) {
      failed(e);
    }
    // The replays kept, for each saved session's way to its latest: read apart, so that a list of them that cannot be read
    // (locked after a restart) leaves the sidebar as it is, without them.
    const mine = ++runsTurn;
    api<{ runs: Run[] }>('GET', '/api/runs').then(
      (listed) => mine === runsTurn && (runs = listed.runs),
      () => {},
    );
  }
  /** The replays kept (`GET /api/runs`), and the one open in the player over the page, from an entry's own button. */
  let runs: Run[] = $state([]);
  /** The latest reading of them only: an older answer that comes last changes nothing. */
  let runsTurn = 0;
  let replaying: Run | null = $state(null);
  /** A saved session's latest replay, if one is kept. */
  const latestRun = (profile: string | null | undefined): Run | undefined =>
    profile ? runs.filter((r) => r.profile === profile).reduce<Run | undefined>((a, r) => (!a || r.stopped > a.stopped ? r : a), undefined) : undefined;
  $effect(() => followLists(() => void load()));
  // A replay forgotten on the Replays page: its session's button goes, or opens the one before it.
  $effect(() => {
    const again = () => void load();
    addEventListener('easi-runs-changed', again);
    return () => removeEventListener('easi-runs-changed', again);
  });
  $effect(() => {
    load();
  });
  /** The saved sessions not running now. */
  const stopped = $derived.by((): ProfileInfo[] => (profiles as ProfileList | null)?.profiles.filter((p) => p.session === null) ?? []);

  /** The start dialog, for a new session or `resume`: what an earlier one said is behind. */
  function open(resume: ProfileInfo | null): void {
    // Whatever else is open beside it (a page's dialog) goes first, so the form is the one in the screen's place; one
    // busy with what it sends stays, and the form waits for another click.
    if (!closeDialogs()) return;
    unstarted = null;
    starter?.open(resume);
  }

  // The form, once, as soon as it can open (see `startOpen`).
  let opened = false;
  $effect(() => {
    if (startOpen && !opened && fresh && profiles !== null) {
      opened = true;
      open(null);
    }
  });
  /** Opens the form that starts a session, from outside (the home's own button). */
  export function startNew(): void {
    // Not before the lists it needs are read (the proxies it may use, say): then, as soon as they are, once, whether
    // the home's own opening asked for it too or not.
    if (fresh && profiles !== null) open(null);
    else if (!(startOpen && !opened)) wanted = true;
  }
  let wanted = $state(false);
  $effect(() => {
    if (wanted && fresh && profiles !== null) {
      wanted = false;
      open(null);
    }
  });

  /** Closes a running session: one from a saved session is saved as it closes; any other is gone, so it is asked first. */
  async function closeRunning(s: SessionInfo): Promise<void> {
    if (!s.profile && !confirm(t('sessions.discard.confirm', { name: s.url }))) return;
    // The one beside it stops as its bar stops it, and the view leaves it as it does then.
    if (s.id === id && onCloseOpen) return onCloseOpen();
    // Closed, its picture goes at once, whenever the list is read again.
    await api('DELETE', `/api/sessions/${s.id}`).then(() => forgetPicture(s.id), failed);
    void load();
  }
  /** Forgets a replay for good, once asked: the player goes to the session's one before it, or closes with none. */
  async function forget(run: Run): Promise<void> {
    if (!confirm(t('timeline.runs.forget.confirm', { name: run.label }))) return;
    try {
      await api('DELETE', `/api/runs/${run.id}`);
    } catch (e) {
      return failed(e);
    }
    runs = runs.filter((r) => r.id !== run.id);
    replaying = latestRun(run.profile) ?? null;
    void load();
  }
  /** Deletes a saved session for good, once asked. */
  async function removeSaved(p: ProfileInfo): Promise<void> {
    if (!confirm(t('sessions.delete.confirm', { name: p.name }))) return;
    await api('DELETE', `/api/profiles/${p.id}`).catch(failed);
    void load();
  }

  function toggle(): void {
    expanded = !expanded;
    remember(KEY, expanded ? null : 'collapsed');
  }
  const go = (route: Parameters<typeof hashOf>[0]) => (location.hash = hashOf(route));
  const item = $derived(`flex h-9 w-full items-center gap-2.5 rounded-lg text-sm transition ${expanded ? 'px-2.5' : 'justify-center'} ${focusRing}`);
  /** An entry with its own action on its right (see `action`): its name keeps clear of it while it shows. */
  const roomy = $derived(expanded ? 'group-hover:pr-9 group-focus-within:pr-9 [@media(hover:none)]:pr-9' : '');
  /** As `roomy`, for an entry with two actions of its own (its replay beside the other). */
  const roomier = $derived(expanded ? 'group-hover:pr-16 group-focus-within:pr-16 [@media(hover:none)]:pr-16' : '');
</script>

{#snippet entry(name: string, dot: string, state: string, current = false)}
  <span
    class="relative grid size-6 shrink-0 place-items-center rounded-md text-[10px] font-bold uppercase tracking-wide {current ? 'bg-accent text-white' : 'bg-line text-ink'}"
    aria-hidden="true"
  >
    {initials(name)}
    <span class="absolute -right-1 -top-1 size-2 rounded-full ring-2 ring-paper {dot}"></span>
  </span>
  <span class={expanded ? 'min-w-0 flex-1 truncate text-left' : 'sr-only'}>{name}</span>
  {#if state}<span class="sr-only">{state}</span>{/if}
{/snippet}

{#snippet action(icon: string, label: string, act: () => void, shown = false, second = false)}
  <!-- An entry's own action (close, delete; its replay, second from the right), on its right: in sight under the pointer
       or the keyboard, always on a screen with no pointer to hover (a phone's), and always when it is what the entry
       waits for (a deletion to finish). -->
  <button
    type="button"
    class="absolute {second ? 'right-8.5 hover:text-[light-dark(var(--color-accent),#7a9dff)]' : 'right-1 hover:text-bad'} top-1/2 grid size-7 -translate-y-1/2 place-items-center rounded-md bg-paper text-muted transition hover:bg-wash focus-visible:opacity-100 group-hover:opacity-100 [@media(hover:none)]:opacity-100 {shown ? '' : 'opacity-0'} {focusRing}"
    aria-label={label}
    {@attach tip(label)}
    onclick={act}><Icon d={icon} class="size-3.5" /></button
  >
{/snippet}

{#snippet add()}
  <button
    type="button"
    class="flex h-8 w-full items-center justify-center gap-1.5 rounded-lg text-sm font-semibold transition {starting === 'new' ? 'bg-accent-strong text-white' : 'bg-accent-soft text-[light-dark(var(--color-accent),#fff)] hover:bg-accent hover:text-white disabled:opacity-50'} {focusRing}"
    aria-label={t('sessions.new')}
    aria-current={starting === 'new' ? 'page' : undefined}
    {@attach tip(expanded ? '' : t('sessions.new'))}
    disabled={profiles === null || !fresh || starting === 'new'}
    onclick={() => open(null)}
  >
    <Icon d={ICONS.add} class="size-4" stroke={2.4} />{#if expanded}{t('sessions.new')}{/if}
  </button>
{/snippet}

<aside
  class="fixed inset-y-0 left-0 z-50 flex flex-col rounded-r-2xl border-r border-line bg-paper {expanded ? 'w-[15vw] min-w-52 max-w-[16rem]' : 'w-12'}"
  bind:clientWidth={width}
  aria-label={t('session.list.label')}
>
  <!-- The mark, faint behind the list. -->
  {#if expanded}<Mark class="pointer-events-none absolute left-1/2 top-1/2 h-28 w-auto -translate-x-1/2 -translate-y-1/2 opacity-30" />{/if}
  <!-- Its head: expanded, the easi.run name on the left and, by their icons alone (each named on hover and to a screen
       reader), the language, the look and Log out on the right, with the small handle on its edge that collapses it;
       collapsed, the button that expands it, then those three, one under another. -->
  <div class="relative flex shrink-0 {expanded ? 'h-14 items-center justify-between pl-4 pr-4' : 'flex-col items-center gap-1 py-2'}">
    {#if expanded}<Wordmark class="text-[17px]" />{/if}
    <button
      type="button"
      class="grid shrink-0 place-items-center text-muted transition hover:text-ink {expanded ? 'absolute -right-3 top-4 z-10 size-6 rounded-full border border-line bg-paper shadow-sm hover:bg-wash' : 'size-8 rounded-lg hover:bg-wash'} {focusRing}"
      aria-expanded={expanded}
      aria-label={expanded ? t('session.list.hide') : t('session.list.show')}
      {@attach tip(expanded ? t('session.list.hide') : t('session.list.show'))}
      onclick={toggle}
    >
      <Icon d={expanded ? 'm15 6-6 6 6 6' : 'm9 6 6 6-6 6'} class={expanded ? 'size-3' : 'size-4'} stroke={2.2} />
    </button>
    <div
      class="flex items-center gap-0.5 {expanded ? '' : 'flex-col'} [&_label]:size-8 [&_label]:rounded-lg [&_label]:p-0 [&_label]:text-muted [&_label]:hover:bg-wash [&_label]:hover:text-ink [&_label_svg]:size-4 [&_label_svg]:text-current"
    >
      <LanguagePicker rail />
      <ThemePicker rail />
      <button type="button" class="grid size-8 place-items-center rounded-lg text-muted transition hover:bg-wash hover:text-ink {focusRing}" aria-label={t('shell.logout')} {@attach tip(t('shell.logout'))} onclick={onLogout}
        ><Icon d={ICONS.logOut} class="size-4" /></button
      >
    </div>
  </div>
  <div class="flex min-h-0 flex-1 flex-col overflow-y-auto px-2 pb-3 {expanded ? '' : 'items-center'}">
    <div class="mb-5 {expanded ? '' : 'self-stretch'}">{@render add()}</div>
    {#if expanded}
      <!-- What became of the sessions as the server restarted, and files a deletion left behind. -->
      <Resumes {onLogin} compact />
      {#if profiles?.leftovers}<p class="mb-3 px-1 text-xs font-semibold text-bad" role="status">{t('sessions.leftovers', { count: profiles.leftovers })}</p>{/if}
    {/if}
    {#if profiles && !profiles.unlocked}
      <!-- Saved sessions locked (a passkey's sign-in): the password unlocks them, in the screen's place. -->
      <button type="button" class="{item} mb-1 text-muted hover:bg-wash hover:text-ink" {@attach tip(expanded ? '' : t('sessions.unlock.title'))} onclick={() => closeDialogs() && (unlocking = true)}
        ><Icon d={ICONS.lock} class="size-4 shrink-0" /><span class={expanded ? 'truncate' : 'sr-only'}>{t('sessions.unlock.title')}</span></button
      >
    {/if}
    <ul class="w-full space-y-0.5">
      {#each sessions as s (s.id)}
        {@const open = s.id === id}
        {@const watched = shown.profile !== null && shown.profile === s.profile?.id}
        {@const current = watched || (open && starting === null && shown.profile === null)}
        {@const run = latestRun(s.profile?.id)}
        <li class="group relative">
          <a
            class="{item} {run ? roomier : roomy} {current ? `font-semibold text-ink ${expanded ? 'bg-accent-soft' : ''}` : 'text-muted hover:bg-wash hover:text-ink'}"
            href={hashOf({ page: 'session', id: s.id })}
            onclick={(e) => {
              if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
              // A form busy with what it sends stays, and the screen with it.
              if (!closeDialogs()) return e.preventDefault();
              // The session already beside it: back to its screen, no new view.
              if (open) e.preventDefault();
              else fromSidebar();
            }}
            aria-current={current ? 'page' : undefined}
            {@attach tip(expanded ? '' : nameOf(s))}
            {@attach prefetchOn(open || s.failed ? null : s.id)}
          >
            {@render entry(nameOf(s), s.failed ? 'bg-bad' : s.help ? 'bg-you' : 'bg-good', s.failed ? t('sessions.status.failed') : s.help ? t('sessions.status.needsYou') : '', current)}
          </a>
          {#if expanded && run}{@render action(ICONS.replay, t('session.list.replay', { name: nameOf(s) }), () => closeDialogs() && (replaying = run), false, true)}{/if}
          {#if expanded}
            {@render action(
              ICONS.power,
              s.profile ? t('sessions.close', { name: s.profile.name }) : t('sessions.discard', { name: s.url }),
              () => void closeRunning(s),
            )}
          {/if}
        </li>
      {/each}
      {#each stopped as p (p.id)}
        {@const resuming = starting === p.id}
        {@const marked = resuming || shown.profile === p.id}
        {@const run = latestRun(p.id)}
        <li class="group relative">
          <button
            type="button"
            class="{item} {run ? roomier : roomy} {p.removing && expanded ? (run ? 'pr-16' : 'pr-9') : ''} {marked ? `font-semibold text-ink ${expanded ? 'bg-accent-soft' : ''}` : 'text-muted hover:bg-wash hover:text-ink'}"
            {@attach tip(expanded && !p.removing && !p.unsaved ? '' : p.removing ? `${p.name}: ${t('sessions.chip.removing')}. ${t('sessions.removing.help')}` : p.unsaved ? `${p.name}: ${t('sessions.summary.unsaved')}` : p.name)}
            aria-current={marked ? 'page' : undefined}
            disabled={!fresh || resuming || p.removing}
            onclick={() => (profiles?.unlocked ? open(p) : closeDialogs() && (unlocking = true))}
          >
            {@render entry(
              p.name,
              p.removing || p.unsaved ? 'bg-bad' : 'bg-line',
              p.removing ? t('sessions.chip.removing') : p.unsaved ? t('sessions.summary.unsaved') : t('session.list.stopped'),
              marked,
            )}
          </button>
          {#if expanded && run}{@render action(ICONS.replay, t('session.list.replay', { name: p.name }), () => closeDialogs() && (replaying = run), false, true)}{/if}
          {#if expanded}{@render action(ICONS.delete, t('sessions.delete', { name: p.name }), () => void removeSaved(p), p.removing)}{/if}
        </li>
      {/each}
    </ul>
    {#if (unstarted ?? error) && expanded}<p class="mt-2 px-2.5 text-xs font-semibold text-bad" role="alert">{(unstarted ?? error)?.()}</p>{/if}
  </div>
  <!-- At the foot, always, under a line: a newer release when one is out, then the admin's pages, each beside this
       sidebar. -->
  <div class="shrink-0 border-t border-line {expanded ? '' : 'flex flex-col items-center'}">
    {#if update.latest}
      <div class="w-full px-2 pt-2 {expanded ? '' : 'flex justify-center'}">
        <button
          type="button"
          class="flex h-8 items-center gap-2 rounded-full bg-[light-dark(#e8eeff,#151d36)] text-[13px] font-semibold text-[light-dark(#1e40af,#9db4ff)] ring-1 ring-[light-dark(#c9d6fb,#22305a)] transition hover:bg-[light-dark(#dde6ff,#1a2444)] {expanded ? 'px-3' : 'w-8 justify-center'} {focusRing}"
          {@attach tip(expanded ? '' : t('shell.update.pill'))}
          onclick={() => closeDialogs() && (updating = true)}
          ><span class="relative flex size-2 shrink-0"><span class="absolute inset-0 animate-ping rounded-full bg-current opacity-60 motion-reduce:hidden"></span><span class="relative size-2 rounded-full bg-current"></span></span><span class={expanded ? 'truncate' : 'sr-only'}>{t('shell.update.pill')}</span></button
        >
      </div>
    {/if}
    <nav class="w-full px-2 py-2" aria-label={t('shell.nav')}>
      <ul class="space-y-0.5 {expanded ? '' : 'flex flex-col items-center'}">
        <!-- Replays are reached from each saved session's own button instead (its address, #replays, still opens them all). -->
        {#each PAGES.filter((each) => each !== 'replays') as p (p)}
          {@const current = p === at}
          <li class="w-full">
            <a
              class="{item} {current ? `font-semibold text-[light-dark(var(--color-accent),#7a9dff)] ${expanded ? 'bg-accent-soft' : ''}` : 'text-muted hover:bg-wash hover:text-ink'}"
              href={hashOf({ page: p })}
              aria-current={current ? 'page' : undefined}
              {@attach tip(expanded ? '' : t(`shell.page.${p}`))}
              onclick={(e) => {
                if (e.button !== 0 || e.metaKey || e.ctrlKey || e.shiftKey || e.altKey) return;
                // A form busy with what it sends stays, and its page with it (its answer may hold a secret shown once).
                if (!closeDialogs()) return e.preventDefault();
                if (current) onReopen?.();
              }}
              ><Icon d={PAGE_ICONS[p]} class="size-4 shrink-0" /><span class={expanded ? 'truncate' : 'sr-only'}>{t(`shell.page.${p}`)}</span></a
            >
          </li>
        {/each}
      </ul>
    </nav>
  </div>
</aside>

<Unlock bind:open={unlocking} subtitle={t('sessions.unlock.subtitle')} onUnlocked={() => void load()} {onLogin} />

<Dialog bind:open={() => updating && update.latest !== null, (on) => (updating = on)} title={t('shell.update.title')} icon={ICONS.retry}>
  <UpdateNotice onHidden={() => (updating = false)} />
</Dialog>

{#if replaying}
  {@const of = replaying.profile}
  {#key replaying.id}<Replay
      id={replaying.id}
      label={replaying.label}
      live={false}
      at={null}
      runs={runs.filter((r) => r.profile === of)}
      profile={of}
      onpick={(run) => (replaying = run)}
      onforget={() => void forget(replaying!)}
      onClose={() => (replaying = null)}
      {onLogin}
    />{/key}
{/if}

<StartSession
  bind:this={starter}
  bind:shown={starting}
  bind:profiles
  {egresses}
  {tokens}
  alive={page.alive}
  {failed}
  onStarted={(started) => go({ page: 'session', id: started })}
  onUnstarted={(said) => (unstarted = said)}
  onChange={load}
  onAgents={() => go({ page: 'agents' })}
  onProxies={() => go({ page: 'proxies' })}
/>
