<script lang="ts">
  // The replays the admin keeps (`GET /api/runs`), as the player itself in the screen's place: the latest one open, and
  // the days of all of them in its calendar to move to any other (RunCalendar), each forgotten from the player's head.
  // It is the page: it closes as the page is left, from the sidebar, and Escape leaves it as it is.
  // A session's own replays open from its entry in the sidebar too. With none, the page says where they come from;
  // after a restart only the password opens them, asked here.
  import { followLists } from './updates.ts';
  import Button from './Button.svelte';
  import EmptyState from './EmptyState.svelte';
  import PageHeader from './PageHeader.svelte';
  import Replay from './Replay.svelte';
  import Skeleton from './Skeleton.svelte';
  import Unlock from './Unlock.svelte';
  import { ICONS } from './icons.ts';
  import { type Said, t } from '../i18n/index.svelte.ts';
  import { api, type Run, statusOf } from './api.ts';
  import { errorOf } from './errors.ts';

  let { onLogin }: { onLogin: () => void } = $props();

  /** Null until they are read. */
  let runs: Run[] | null = $state(null);
  /** How many archives only the password opens. */
  let locked = $state(0);
  let unlocking = $state(false);
  /** The replay picked; the latest while none is. */
  let picked: string | null = $state(null);
  let failure: Said | null = $state(null);
  const open = $derived.by(() => {
    if (!runs?.length) return null;
    return runs.find((r) => r.id === picked) ?? runs.reduce((a, r) => (r.stopped > a.stopped ? r : a));
  });

  // The latest load's answer only: one asked before a forget (or another load) changes nothing once it comes.
  let turn = 0;
  async function load() {
    const mine = ++turn;
    try {
      const listed = await api<{ runs: Run[]; locked: number }>('GET', '/api/runs');
      if (mine !== turn) return;
      [runs, locked, failure] = [listed.runs, listed.locked, null];
    } catch (e) {
      if (mine !== turn) return;
      if (statusOf(e) === 401) return onLogin();
      failure = errorOf(e);
    }
  }
  // Again when it changes: a session that stops meanwhile joins them.
  $effect(() => {
    void load();
    return followLists(() => void load());
  });

  async function forget(run: Run) {
    if (!confirm(t('timeline.runs.forget.confirm', { name: run.label }))) return;
    try {
      await api('DELETE', `/api/runs/${run.id}`);
      if (picked === run.id) picked = null;
      await load();
      // The sidebar's ways to a session's replays read them again (SessionList).
      dispatchEvent(new Event('easi-runs-changed'));
    } catch (e) {
      if (statusOf(e) === 401) return onLogin();
      failure = errorOf(e);
    }
  }
</script>

{#if open}
  <!-- What went wrong forgetting one, over the player it would otherwise hide under. -->
  {#if failure}<p class="fixed left-[calc(var(--side,0px)+1rem)] top-4 z-50 rounded-xl bg-bad px-4 py-2.5 text-sm font-semibold text-white shadow-lg" role="alert">{failure()}</p>{/if}
  {#key open.id}
    <Replay
      id={open.id}
      label={open.label}
      live={false}
      at={null}
      runs={runs ?? []}
      profile={open.profile}
      onpick={(run) => (picked = run.id)}
      onforget={() => void forget(open)}
      {locked}
      onunlock={() => (unlocking = true)}
      under
      onClose={() => {}}
      {onLogin}
    />
  {/key}
{:else}
  <PageHeader icon={ICONS.replay} title={t('shell.page.replays')} subtitle={t('timeline.runs.subtitle')} />
  <p class="mt-6 font-semibold text-bad empty:hidden" role="alert">{failure?.()}</p>
  {#if locked > 0}
    <div class="mt-8 flex flex-wrap items-center justify-between gap-4 rounded-2xl bg-card px-5 py-4">
      <p class="max-w-lg text-sm text-muted">{t('timeline.runs.locked')}</p>
      <Button variant="primary" icon={ICONS.unlock} onclick={() => (unlocking = true)}>{t('sessions.unlock')}</Button>
    </div>
  {:else if runs === null}
    {#if !failure}<Skeleton said={t('sessions.loading')} />{/if}
  {:else}
    <EmptyState points={[t('timeline.replays.empty')]} />
  {/if}
{/if}

<Unlock bind:open={unlocking} subtitle={t('timeline.runs.locked')} onUnlocked={() => void load()} {onLogin} />
