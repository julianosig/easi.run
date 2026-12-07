<script lang="ts">
  // The admin's settings for every agent, each part a page of its own under the settings (`#settings/<part>`, so a link
  // opens it and Back and Forward move between them): what agents may do with files, how sharp their replays are, and
  // where they call you from. Its parts are tabs under its head, the open one in the blue.
  import AgentFiles from './AgentFiles.svelte';
  import ReplayQuality from './ReplayQuality.svelte';
  import { ICONS } from './icons.ts';
  import { t } from '../i18n/index.svelte.ts';
  import Icon from './Icon.svelte';
  import Notifications from './Notifications.svelte';
  import PageHeader from './PageHeader.svelte';
  import { SETTINGS, settingsPartOf, type SettingsPart } from './route.ts';
  import { focusRing } from './ui.ts';

  let { onLogin }: { onLogin: () => void } = $props();

  let part: SettingsPart = $state(settingsPartOf(location.hash));
  $effect(() => {
    const follow = () => (part = settingsPartOf(location.hash));
    addEventListener('hashchange', follow);
    return () => removeEventListener('hashchange', follow);
  });
  const PARTS: Record<SettingsPart, { icon: string; title: () => string }> = {
    files: { icon: ICONS.download, title: () => t('agents.files.title') },
    replay: { icon: ICONS.replay, title: () => t('agents.replay.title') },
    notifications: { icon: ICONS.link, title: () => t('agents.notify.title') },
  };
</script>

<PageHeader icon={ICONS.settings} title={t('shell.page.settings')} subtitle={t('agents.settings.subtitle')} />
<nav class="mt-8 flex flex-wrap gap-2" aria-label={t('shell.page.settings')}>
  {#each SETTINGS as each (each)}
    {@const open = each === part}
    <a
      href="#settings/{each}"
      class="inline-flex items-center gap-2 rounded-full px-4 py-2 text-sm font-semibold transition {open
        ? 'bg-accent-soft text-[light-dark(var(--color-accent),#7a9dff)]'
        : 'bg-card text-muted hover:text-ink'} {focusRing}"
      aria-current={open ? 'page' : undefined}
      ><Icon d={PARTS[each].icon} class="size-4" />{PARTS[each].title()}</a
    >
  {/each}
</nav>
<!-- The open part: its own title is the tab's, read aloud but not shown twice; its line of what it is stays. -->
<div class="[&>section:first-child]:mt-6 [&>section>h2]:sr-only [&>section>h2+p]:mt-0">
  {#if part === 'files'}<AgentFiles {onLogin} />{:else if part === 'replay'}<ReplayQuality {onLogin} />{:else}<Notifications {onLogin} />{/if}
</div>
