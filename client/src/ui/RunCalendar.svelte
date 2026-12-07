<script lang="ts">
  // The days a session's replays are of, to move between them from the player: a pill naming the open replay's day and
  // time, and under it a month's calendar where each day that holds a replay is marked (in the ink, a dot under it) and
  // can be picked, the others shown but not; the open one's day in the blue. A day with one replay opens it; a day with
  // several lists their times under the month, each opening its own. The months move by their arrows.
  import { i18n, t } from '../i18n/index.svelte.ts';
  import type { Run } from './api.ts';
  import Icon from './Icon.svelte';
  import { ICONS } from './icons.ts';
  import { dayOf } from './replays.ts';
  import { focusRing } from './ui.ts';

  let { runs, current, onpick }: { runs: readonly Run[]; current: string; onpick: (run: Run) => void } = $props();

  let open = $state(false);
  let root: HTMLDivElement | undefined = $state();
  const now = $derived(runs.find((r) => r.id === current));
  /** Whether the replays are of more than one session: each day's list then names whose each one is. */
  const mixed = $derived(new Set(runs.map((r) => r.label)).size > 1);
  /** The replays of each day, newest first. */
  const byDay = $derived.by(() => {
    const days = new Map<string, Run[]>();
    for (const run of [...runs].sort((a, b) => b.started - a.started)) {
      const day = dayOf(run.started);
      days.set(day, [...(days.get(day) ?? []), run]);
    }
    return days;
  });
  /** The month shown, as its first day; the open replay's to begin with. */
  let month = $state(new Date());
  let picked: string | null = $state(null);
  $effect(() => {
    if (!open) return;
    const at = new Date(now?.started ?? Date.now());
    month = new Date(at.getFullYear(), at.getMonth(), 1);
    picked = now ? dayOf(now.started) : null;
    // Closed by a press outside it, or Escape.
    const away = (e: PointerEvent) => root && !root.contains(e.target as Node) && (open = false);
    addEventListener('pointerdown', away, true);
    return () => removeEventListener('pointerdown', away, true);
  });

  const format = $derived({
    pill: new Intl.DateTimeFormat(i18n.locale, { month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit' }),
    month: new Intl.DateTimeFormat(i18n.locale, { month: 'long', year: 'numeric' }),
    day: new Intl.DateTimeFormat(i18n.locale, { dateStyle: 'full' }),
    weekday: new Intl.DateTimeFormat(i18n.locale, { weekday: 'narrow' }),
    time: new Intl.DateTimeFormat(i18n.locale, { hour: 'numeric', minute: '2-digit' }),
  });
  /** The month's days in weeks from Monday, with blanks before its first. */
  const cells = $derived.by(() => {
    const first = new Date(month.getFullYear(), month.getMonth(), 1);
    const count = new Date(month.getFullYear(), month.getMonth() + 1, 0).getDate();
    const blanks = (first.getDay() + 6) % 7;
    return [...Array(blanks).fill(null), ...Array.from({ length: count }, (_, i) => new Date(month.getFullYear(), month.getMonth(), i + 1))] as (Date | null)[];
  });
  const weekdays = $derived(Array.from({ length: 7 }, (_, i) => format.weekday.format(new Date(2024, 0, 1 + i))));
  const move = (by: number) => (month = new Date(month.getFullYear(), month.getMonth() + by, 1));
  function choose(day: string) {
    const these = byDay.get(day) ?? [];
    if (these.length === 1 && !mixed) {
      open = false;
      onpick(these[0]!);
    } else picked = day;
  }
</script>

<div class="relative" bind:this={root}>
  <button
    type="button"
    class="flex w-full items-center gap-2 rounded-full bg-wash px-3 py-1.5 text-[12px] font-semibold text-ink ring-1 ring-line transition hover:ring-ink/25 {focusRing}"
    aria-expanded={open}
    aria-haspopup="dialog"
    onclick={() => (open = !open)}
    onkeydown={(e) => e.key === 'Escape' && open && (e.preventDefault(), e.stopPropagation(), (open = false))}
  >
    <Icon d={ICONS.calendar} class="size-3.5 shrink-0 text-[light-dark(var(--color-accent),#7a9dff)]" />
    <span class="min-w-0 flex-1 truncate text-left">{now ? format.pill.format(now.started) : t('replay.dates')}</span>
    <span class="shrink-0 font-normal tabular-nums text-muted">{t('replay.dates.count', { count: byDay.size })}</span>
    <Icon d={ICONS.collapse} class="size-3.5 shrink-0 text-muted transition {open ? 'rotate-180' : ''}" />
  </button>
  {#if open}
    <div
      class="absolute inset-x-0 top-full z-30 mt-1.5 rounded-2xl bg-paper p-3 ring-1 ring-line shadow-[0_18px_40px_-18px_rgb(0_0_0/0.6)]"
      role="dialog"
      aria-label={t('replay.dates')}
      tabindex="-1"
      onkeydown={(e) => e.key === 'Escape' && (e.preventDefault(), e.stopPropagation(), (open = false))}
    >
      <div class="flex items-center justify-between">
        <button type="button" class="grid size-7 place-items-center rounded-full text-muted transition hover:bg-wash hover:text-ink {focusRing}" aria-label={t('replay.month.previous')} onclick={() => move(-1)}
          ><Icon d={ICONS.previousMonth} class="size-4" /></button
        >
        <span class="text-[13px] font-semibold capitalize">{format.month.format(month)}</span>
        <button type="button" class="grid size-7 place-items-center rounded-full text-muted transition hover:bg-wash hover:text-ink {focusRing}" aria-label={t('replay.month.next')} onclick={() => move(1)}
          ><Icon d={ICONS.nextMonth} class="size-4" /></button
        >
      </div>
      <div class="mt-2 grid grid-cols-7 gap-0.5 text-center" role="grid">
        {#each weekdays as w, i (i)}<span class="py-1 text-[10.5px] font-semibold uppercase text-muted" aria-hidden="true">{w}</span>{/each}
        {#each cells as cell, i (i)}
          {#if cell}
            {@const day = dayOf(cell.getTime())}
            {@const has = byDay.has(day)}
            {@const isOpen = now !== undefined && day === dayOf(now.started)}
            <button
              type="button"
              class="relative grid h-8 place-items-center rounded-lg text-[12.5px] tabular-nums transition {focusRing} {isOpen
                ? 'bg-[#1e40af] font-semibold text-white'
                : has
                  ? `font-semibold text-ink hover:bg-wash ${picked === day ? 'bg-accent-soft' : ''}`
                  : 'cursor-default text-muted/40'}"
              disabled={!has}
              aria-label={has ? `${format.day.format(cell)} · ${t('replay.count', { count: byDay.get(day)!.length })}` : format.day.format(cell)}
              aria-current={isOpen ? 'date' : undefined}
              onclick={() => choose(day)}
            >
              {cell.getDate()}
              {#if has && !isOpen}<span class="absolute bottom-1 size-1 rounded-full bg-[light-dark(var(--color-accent),#7a9dff)]" aria-hidden="true"></span>{/if}
            </button>
          {:else}
            <span></span>
          {/if}
        {/each}
      </div>
      {#if picked && (byDay.get(picked)?.length ?? 0) > (mixed ? 0 : 1)}
        <!-- The replays of a day picked, by their times (and whose, when they are of several sessions). -->
        <ul class="mt-3 grid gap-1 border-t border-line pt-3">
          {#each byDay.get(picked) ?? [] as run (run.id)}
            <li>
              <button
                type="button"
                class="flex w-full items-center justify-between gap-2 overflow-hidden rounded-lg px-2.5 py-1.5 text-[12.5px] transition hover:bg-wash {focusRing} {run.id === current ? 'font-semibold text-[light-dark(var(--color-accent),#7a9dff)]' : 'text-ink'}"
                aria-current={run.id === current ? 'true' : undefined}
                onclick={() => ((open = false), onpick(run))}
                ><span class="min-w-0 truncate text-left">{#if mixed}<span class="font-semibold">{run.label}</span>{' · '}{/if}{format.time.formatRange(run.started, Math.max(run.started, run.stopped))}</span><Icon d={ICONS.nextMonth} class="size-3.5 shrink-0 text-muted" /></button
              >
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>
