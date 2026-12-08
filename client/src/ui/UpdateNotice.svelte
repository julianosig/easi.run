<script lang="ts">
  // What changed since the release this installation runs, in the page's language, and the command that updates it:
  // the dialog the sidebar's update pill opens (SessionList.svelte, update.svelte.ts).
  import Button from './Button.svelte';
  import { ICONS } from './icons.ts';
  import { i18n, t } from '../i18n/index.svelte.ts';
  import { copyText } from './api.ts';
  import { hideUpdate, update } from './update.svelte.ts';

  let { onHidden }: { /** Hidden until the next release: its dialog closes. */ onHidden: () => void } = $props();

  const COMMAND = 'curl -fsSLO https://easi.run/install.sh && bash install.sh --update';
  /** The days shown at first; the earlier ones wait for a click. */
  const FIRST = 3;

  let copied = $state(false);
  let all = $state(false);
  // A day's releases read as one.
  const days = $derived(
    update.releases.reduce<{ date: string; changes: Record<string, string>[] }[]>((list, release) => {
      const last = list.at(-1);
      if (last?.date === release.date) last.changes.push(...release.changes);
      else list.push({ date: release.date, changes: [...release.changes] });
      return list;
    }, []),
  );

  const said = (change: Record<string, string>): string => {
    const text = change[i18n.locale];
    return typeof text === 'string' ? text : (change.en ?? '');
  };
  const day = (date: string): string => {
    const at = new Date(`${date}T00:00:00Z`);
    return Number.isNaN(at.getTime()) ? date : new Intl.DateTimeFormat(i18n.locale, { dateStyle: 'medium', timeZone: 'UTC' }).format(at);
  };
</script>

{#if days.length}
  <h3 class="mt-2 text-sm font-semibold">{t('shell.update.changes')}</h3>
  {#each all ? days : days.slice(0, FIRST) as group (group.date)}
    <div class="mt-3">
      <p class="font-mono text-[11px] uppercase tracking-wider text-muted"><time datetime={group.date}>{day(group.date)}</time></p>
      <ul class="mt-1.5 list-disc space-y-1 pl-5 text-sm">
        {#each group.changes as change, i (i)}<li>{said(change)}</li>{/each}
      </ul>
    </div>
  {/each}
  {#if !all && days.length > FIRST}
    <Button size="sm" variant="ghost" class="mt-2" onclick={() => (all = true)}>{t('shell.update.earlier')}</Button>
  {/if}
{/if}
<p class="{days.length ? 'mt-6' : 'mt-2'} text-sm text-muted">{t('shell.update.text')}</p>
<!-- Broken between its words only, so no part of it reads as two. -->
<code class="mt-3 block rounded-2xl bg-card px-4 py-3 text-[13px] leading-relaxed">{#each COMMAND.split(' ') as word, i (i)}{#if i > 0}{' '}{/if}<span class="whitespace-nowrap">{word}</span>{/each}</code>
<div class="mt-4 flex flex-wrap gap-2">
  <Button variant="primary" size="sm" icon={copied ? ICONS.check : ICONS.copy} onclick={async () => (copied = await copyText(COMMAND))}>{copied ? t('shell.update.copied') : t('shell.update.copy')}</Button>
  <Button size="sm" variant="ghost" icon={ICONS.close} onclick={() => (hideUpdate(), onHidden())}>{t('shell.update.hide')}</Button>
</div>
