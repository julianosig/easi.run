<script lang="ts">
  // The documentation: a top bar, the sections in a sidebar, and one section at a time, chosen by the address's hash
  // (#/configuration), and a part of one by its id after it (#/agents/notify). Moving to a section titles the page, scrolls
  // to its top and puts focus on its heading; to a part, it scrolls there.
  import { tick, type Component } from 'svelte';
  import Wordmark from '../lib/Wordmark.svelte';
  import { DEMO, ORIGIN, REPO } from '../lib/site.ts';
  import { focus } from '../lib/focus.ts';
  import Languages from '../lib/Languages.svelte';
  import ThemeMenu from '../lib/ThemeMenu.svelte';
  import Suggest from '../lib/Suggest.svelte';
  import { pathOf } from '../i18n/locale.ts';
  import { CATALOGS, locale, localized, say, t } from './i18n.ts';
  import Agent from './pages/Agent.svelte';
  import Agents from './pages/Agents.svelte';
  import Api from './pages/Api.svelte';
  import Browser from './pages/Browser.svelte';
  import Clients from './pages/Clients.svelte';
  import Configuration from './pages/Configuration.svelte';
  import Demo from './pages/Demo.svelte';
  import Egress from './pages/Egress.svelte';
  import Operations from './pages/Operations.svelte';
  import Overview from './pages/Overview.svelte';
  import QuickStart from './pages/QuickStart.svelte';
  import Security from './pages/Security.svelte';
  import Sessions from './pages/Sessions.svelte';

  /** Its language's messages could not load: shown in English, and said so. */
  let { fellBack = false }: { fellBack?: boolean } = $props();

  type Section = { id: string; page: Component };
  const groups: { name: string; sections: Section[] }[] = [
    {
      name: 'start',
      sections: [
        { id: 'overview', page: Overview },
        { id: 'quick-start', page: QuickStart },
        { id: 'sessions', page: Sessions },
      ],
    },
    {
      name: 'configure',
      sections: [
        { id: 'configuration', page: Configuration },
        { id: 'egress', page: Egress },
        { id: 'browser', page: Browser },
      ],
    },
    {
      name: 'build',
      sections: [
        { id: 'agents', page: Agents },
        { id: 'agent', page: Agent },
        { id: 'api', page: Api },
        { id: 'clients', page: Clients },
      ],
    },
    {
      name: 'run',
      sections: [
        { id: 'operations', page: Operations },
        { id: 'demo', page: Demo },
        { id: 'security', page: Security },
      ],
    },
  ];
  const all = groups.flatMap((g) => g.sections);
  const title = (s: Section) => say(`shell.section.${s.id}`);
  const first = all[0]!;

  const fromHash = () => (all.find((s) => s.id === location.hash.split('/')[1]) ?? first).id;
  let currentId = $state(fromHash());
  const current = $derived(all.find((s) => s.id === currentId) ?? first);
  let heading: HTMLElement | undefined = $state();
  let mounted = false;

  async function show() {
    currentId = fromHash();
    document.title = t('shell.title', { section: title(current) });
    const opening = !mounted;
    mounted = true;
    await tick();
    const part = document.getElementById(location.hash.split('/')[2] ?? '');
    if (part) {
      // The page's fonts still move it as they arrive: there once they have.
      await document.fonts.ready;
      return part.scrollIntoView();
    }
    if (opening) return;
    scrollTo({ top: 0 });
    heading?.querySelector('h1')?.focus();
  }
  show();

  const index = $derived(all.findIndex((s) => s.id === currentId));
  const previous = $derived(all[index - 1]);
  const next = $derived(all[index + 1]);
</script>

<svelte:window onhashchange={show} />

<Suggest current={locale()} catalogs={CATALOGS} area="shell" />

<!-- The first page's menu bar: floating, rounded, above the page. -->
<header class="sticky top-3 z-30 px-4">
  <div
    class="mx-auto flex h-16 max-w-[80rem] items-center gap-3 rounded-2xl border border-line bg-surface/90 pl-4 pr-2 shadow-[0_10px_34px_-14px_rgb(20_40_75/0.28)] backdrop-blur-md sm:pl-5 sm:pr-3"
  >
    <a href={pathOf(locale())} class="flex items-center gap-2 rounded-lg {focus}" aria-label={t('shell.home')}>
      <Wordmark class="text-[20px] sm:text-[22px]" mark />
      <span class="ml-1 rounded-md border border-line px-1.5 py-0.5 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-muted">{t('shell.badge')}</span>
    </a>
    <nav class="ml-auto flex items-center gap-0.5 text-[15px] font-semibold sm:gap-1" aria-label={t('shell.site')}>
      <a href={localized(`${ORIGIN}/`)} class="hidden rounded-xl px-3 py-2 text-ink/75 transition hover:bg-wash hover:text-ink sm:block {focus}">{t('shell.nav.home')}</a>
      <a href={localized(`${ORIGIN}${DEMO.url}`)} class="hidden rounded-xl px-3 py-2 text-ink/75 transition hover:bg-wash hover:text-ink sm:block {focus}">{t('shell.nav.demo')}</a>
      <Languages current={locale()} label={t('shell.language')} />
      <ThemeMenu
        label={t('shell.theme')}
        names={{ system: t('shell.theme.system'), light: t('shell.theme.light'), dark: t('shell.theme.dark') }}
      />
      <a href={REPO} class="flex items-center gap-2 rounded-xl border border-line px-2.5 py-2 text-ink transition hover:bg-wash sm:px-3 {focus}" aria-label="GitHub">
        <svg viewBox="0 0 24 24" class="size-[18px]" fill="currentColor" aria-hidden="true"><path d="M12 2a10 10 0 0 0-3.2 19.5c.5.1.7-.2.7-.5v-1.7c-2.8.6-3.4-1.3-3.4-1.3-.4-1.2-1.1-1.5-1.1-1.5-.9-.6.1-.6.1-.6 1 .1 1.5 1 1.5 1 .9 1.5 2.4 1.1 2.9.8.1-.6.4-1.1.6-1.3-2.2-.3-4.6-1.1-4.6-5 0-1.1.4-2 1-2.7-.1-.3-.4-1.3.1-2.7 0 0 .8-.3 2.8 1a9.6 9.6 0 0 1 5 0c2-1.3 2.8-1 2.8-1 .5 1.4.2 2.4.1 2.7.6.7 1 1.6 1 2.7 0 3.9-2.3 4.7-4.6 5 .4.3.7.9.7 1.9V21c0 .3.2.6.7.5A10 10 0 0 0 12 2z" /></svg>
        <span class="max-sm:hidden">GitHub</span>
      </a>
    </nav>
  </div>
</header>

<div class="mx-auto grid max-w-[80rem] gap-10 px-5 md:grid-cols-[14rem_minmax(0,1fr)]">
  <label class="mt-6 block md:hidden">
    <span class="sr-only">{t('shell.section')}</span>
    <select
      class="w-full rounded-xl border border-line bg-paper px-4 py-3 text-[15px] font-semibold {focus}"
      value={currentId}
      onchange={(e) => (location.hash = `#/${e.currentTarget.value}`)}
    >
      {#each groups as group (group.name)}
        <optgroup label={say(`shell.group.${group.name}`)}>
          {#each group.sections as s (s.id)}<option value={s.id}>{title(s)}</option>{/each}
        </optgroup>
      {/each}
    </select>
  </label>
  <nav class="hidden md:sticky md:top-20 md:block md:h-[calc(100vh-5rem)] md:overflow-y-auto md:py-8" aria-label={t('shell.documentation')}>
    {#each groups as group (group.name)}
      <p class="mt-6 px-3 font-mono text-[11px] font-semibold uppercase tracking-[0.14em] text-muted first:mt-4 md:first:mt-0">{say(`shell.group.${group.name}`)}</p>
      <ul class="mt-1.5 space-y-0.5">
        {#each group.sections as s (s.id)}
          <li>
            <a
              href="#/{s.id}"
              class="block rounded-xl px-3 py-1.5 text-[15px] font-medium transition {s.id === currentId ? 'bg-accent-soft text-accent' : 'text-ink hover:bg-wash'} {focus}"
              aria-current={s.id === currentId ? 'page' : undefined}>{title(s)}</a
            >
          </li>
        {/each}
      </ul>
    {/each}
  </nav>

  <main class="doc min-w-0 max-w-[48rem] pb-24 pt-6 md:pt-10" bind:this={heading}>
    {#if fellBack}<p class="mb-6 rounded-xl bg-wash px-4 py-3 text-sm text-muted" role="status">{t('shell.loading')}</p>{/if}
    {#key current}
      <current.page />
    {/key}
    <div class="mt-16 flex justify-between gap-4 border-t border-line pt-6 text-sm">
      {#if previous}<a href="#/{previous.id}" class="rounded no-underline {focus}">← {title(previous)}</a>{:else}<span></span>{/if}
      {#if next}<a href="#/{next.id}" class="rounded no-underline {focus}">{title(next)} →</a>{/if}
    </div>
  </main>
</div>
