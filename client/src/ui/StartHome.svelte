<script lang="ts">
  // The home with no session running: the sidebar, and beside it the form that starts one, open at once; closed without
  // starting, the screen's place keeps one button that opens it again. Its dialogs fill the screen's place (Dialog.svelte).
  import { setContext } from 'svelte';
  import { t } from '../i18n/index.svelte.ts';
  import Icon from './Icon.svelte';
  import { ICONS } from './icons.ts';
  import Mark from './Mark.svelte';
  import SessionList from './SessionList.svelte';
  import { focusRing } from './ui.ts';

  let { onLogin, onLogout }: { onLogin: () => void; onLogout: () => void } = $props();

  setContext('dialogs-in-place', true);
  let side = $state(0);
  let list: SessionList | undefined = $state();
  // What sits beside the sidebar keeps clear of it, as on a session.
  $effect(() => {
    document.documentElement.style.setProperty('--side', `${side}px`);
    return () => document.documentElement.style.removeProperty('--side');
  });
</script>

<SessionList bind:this={list} bind:side startOpen {onLogin} {onLogout} />
<main class="fixed inset-y-0 right-0 grid place-items-center bg-wash" style:left="{side}px">
  <div class="flex flex-col items-center gap-6">
    <Mark class="h-16 w-auto opacity-30" />
    <button
      type="button"
      class="flex items-center gap-2 rounded-xl bg-accent-strong px-4 py-2.5 text-sm font-semibold text-white transition hover:bg-accent {focusRing}"
      onclick={() => list?.startNew()}
    >
      <Icon d={ICONS.add} class="size-4" stroke={2.4} />{t('sessions.new')}
    </button>
  </div>
</main>
