<script lang="ts">
  // The logged-in admin's frame for its pages: the sidebar every view shares (SessionList, open on its Settings tab, the
  // page marked), and the page in the screen's place beside it, where its dialogs open too (Dialog.svelte).
  import { setContext, type Snippet } from 'svelte';
  import SessionList from './SessionList.svelte';
  import UpdateNotice from './UpdateNotice.svelte';
  import type { Page } from './route.ts';

  let {
    page,
    onLogin,
    onLogout,
    onReopen,
    children,
  }: {
    page: Page;
    onLogin: () => void;
    onLogout: () => void;
    /** Its open page's link chosen again (a plain click; one for a new tab or window leaves this page be): the page
     * from its start (from a step inside it, say). */
    onReopen: () => void;
    children: Snippet;
  } = $props();

  setContext('dialogs-in-place', true);
  let side = $state(0);
  // What sits beside the sidebar keeps clear of it, as on a session.
  $effect(() => {
    document.documentElement.style.setProperty('--side', `${side}px`);
    return () => document.documentElement.style.removeProperty('--side');
  });
</script>

<div class="min-h-dvh bg-paper">
  <SessionList bind:side at={page} {onLogin} {onLogout} {onReopen} />
  <main style:padding-left="{side}px">
    <div class="mx-auto max-w-4xl px-4 pb-10 pt-8 sm:px-8 md:pt-12 lg:px-12">
      <UpdateNotice />
      {@render children()}
    </div>
  </main>
</div>
