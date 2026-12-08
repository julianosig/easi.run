<script lang="ts">
  // A panel over the page, for a task the page keeps hidden until it is needed (a form, a session's details): the
  // browser's modal dialog, which keeps focus inside it and the page behind it out of reach. Escape or its close button
  // closes it, and focus goes back to what opened it. Beside the admin's sidebar (a session, a page, the home: their
  // `dialogs-in-place` context) it fills the screen's place instead, with no veil and no close button: the sidebar stays
  // in reach beside it, and choosing anything there (the session it covers, another, a page) closes it, as Escape does.
  // Elsewhere (the login, a demo) it floats in the middle over a veiled page.
  import Button from './Button.svelte';
  import { ICONS } from './icons.ts';
  import { getContext, type Snippet, untrack } from 'svelte';
  import { t } from '../i18n/index.svelte.ts';
  import { cover, holdInert } from './covering.svelte.ts';
  import Icon from './Icon.svelte';

  let {
    open = $bindable(false),
    title,
    icon = '',
    subtitle = '',
    wide = false,
    action,
    titled,
    children,
  }: { open?: boolean; title: string; /** Its title drawn otherwise (a mark within its words), `title` its plain words. */ titled?: Snippet | undefined; /** A line icon by its title (see admin.ts). */ icon?: string; subtitle?: string; /** Room for two columns. */ wide?: boolean; /** What it is for, beside its close button, in reach however far it scrolls. */ action?: Snippet; children: Snippet } = $props();

  let dialog: HTMLDialogElement | undefined = $state();
  const heading = $props.id();
  const inPlace = getContext<boolean | undefined>('dialogs-in-place') === true;
  // Over a session's screen (Session.svelte), its title takes the larger, bare form.
  const session = getContext<(() => { name: string; host: string } | null) | undefined>('dialog-session');
  const about = $derived(inPlace ? (session?.() ?? null) : null);

  /** Makes inert what `d` covers in the page's `<main>`, beside the sidebar, which stays as it is. A page's own dialog
   * opens inside it, among the page's controls: every element beside `d` or one of its ancestors there, including
   * those the page adds while it is open. A dialog opened from the sidebar, outside it, covers the whole `<main>`
   * (a session's, marked, follows `covering` itself). The function it returns gives back exactly what it took. */
  function inertBeside(d: HTMLElement): () => void {
    const given = new Map<HTMLElement, () => void>();
    const take = (element: HTMLElement) => given.has(element) || given.set(element, holdInert(element));
    const main = d.closest('main');
    if (!main) {
      document.querySelectorAll<HTMLElement>('main:not([data-follows-covering])').forEach(take);
      return () => given.forEach((giveBack) => giveBack());
    }
    const sweep = () => {
      for (let node: HTMLElement = d; node !== main && node.parentElement; node = node.parentElement) {
        for (const other of node.parentElement.children) if (other !== node && other instanceof HTMLElement) take(other);
      }
    };
    sweep();
    const watch = new MutationObserver(sweep);
    watch.observe(main, { childList: true, subtree: true });
    return () => {
      watch.disconnect();
      given.forEach((giveBack) => giveBack());
    };
  }

  $effect(() => {
    const d = dialog;
    if (!d || !open) return;
    const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    if (inPlace) d.show();
    else d.showModal();
    // Not modal beside the sidebar: what it covers is made inert instead (covering.svelte.ts).
    // Counted outside what this effect follows: counting reads the count, which would run it again.
    const uncover = inPlace ? untrack(cover) : () => {};
    const release = inPlace ? inertBeside(d) : () => {};
    // In place, the sidebar closes it (see `closeDialogs`), and Escape, which a dialog shown so does not hear itself.
    const shut = () => (open = false);
    // One whose form is busy keeps itself open (its `open` stays), and says so (see `closeDialogs`).
    const dismissed = (e: Event) => {
      shut();
      if (open && e instanceof CustomEvent) (e.detail as { refused: boolean }).refused = true;
    };
    // Read once the key has gone all the way: Svelte hands a control's own keydown (`onkeydown`) to it from the page's
    // root, after this listener, and a list inside that closes on Escape says so by preventing the default.
    const escape = (e: KeyboardEvent) => e.key === 'Escape' && setTimeout(() => !e.defaultPrevented && shut());
    if (inPlace) {
      addEventListener('easi-close-dialogs', dismissed);
      d.addEventListener('keydown', escape);
    }
    // Into a form's first field to type in, when it has one; its close button otherwise. A search for a choice (a
    // combobox, whose list opens with its focus) is no such field: it already shows its pick, or waits for its switch.
    d.querySelector<HTMLElement>('input:not([type=checkbox]):not([role=combobox]):not([data-optional]), select:not([data-optional]), textarea')?.focus();
    return () => {
      uncover();
      release();
      removeEventListener('easi-close-dialogs', dismissed);
      d.removeEventListener('keydown', escape);
      // Back to what opened it, unless it went away meanwhile, or the focus is already elsewhere than in this one (in
      // the panel that took its place).
      const focused = document.activeElement;
      const ours = focused === null || focused === document.body || d.contains(focused);
      if (d.open) d.close();
      if (ours && opener?.isConnected) opener.focus();
    };
  });
</script>

<!-- Its title: its icon and words; over a session's screen, its words alone, larger. -->
{#snippet heading_()}
  {#if titled}{@render titled()}{:else}{#if !about && icon}<Icon d={icon} class="size-6 shrink-0 text-accent" />{/if}{title}{/if}
{/snippet}

<dialog
  bind:this={dialog}
  aria-labelledby={heading}
  aria-describedby={subtitle ? `${heading}-sub` : undefined}
  class={inPlace
    ? 'fixed inset-y-0 left-[var(--side,0px)] right-0 z-40 m-0 h-dvh max-h-none w-auto max-w-none overflow-y-auto border-0 bg-paper p-6 text-ink outline-none sm:p-8'
    : `m-auto max-h-[calc(100dvh-2rem)] ${wide ? 'w-[min(58rem,calc(100vw-2rem))]' : 'w-[min(32rem,calc(100vw-2rem))]'} overflow-y-auto rounded-2xl border border-line bg-paper p-6 text-ink outline-none shadow-[0_30px_80px_-30px_rgb(20_40_75/0.55)] backdrop:bg-void/25 backdrop:backdrop-blur-[2px] sm:p-8`}
  oncancel={(e) => {
    e.preventDefault();
    open = false;
  }}
>
  {#if open}
    <!-- In the screen's place, its content keeps the width it has floating, in the middle of that place. -->
    <!-- A container: what it holds lays itself out by the room it has, whatever the window's width (@3xl: and the like). -->
    <div class="@container {inPlace ? `mx-auto w-full ${wide ? 'max-w-[58rem]' : 'max-w-[32rem]'}` : ''}">
    {#if action}
      <!-- Its words beside what it is for, all in reach however far it scrolls. -->
      <div class="sticky -top-6 z-10 -mx-6 -mt-6 flex items-center gap-3 bg-paper px-6 pb-2 pt-6 sm:-top-8 sm:-mx-8 sm:-mt-8 sm:px-8 sm:pt-8">
        <div class="min-w-0 flex-1">
          <h2 id={heading} class="flex items-center gap-2.5 font-semibold {about ? 'text-[1.625rem] leading-tight tracking-[-0.025em]' : 'text-xl tracking-[-0.02em]'}">
            {@render heading_()}
          </h2>
          {#if subtitle}<p id="{heading}-sub" class="{about ? 'mt-2' : 'mt-1.5'} text-sm text-muted">{subtitle}</p>{/if}
        </div>
        {@render action()}
        {#if !inPlace}<Button variant="ghost" size="sm" icon={ICONS.close} label={t('common.close')} class="-mr-2 self-start" onclick={() => (open = false)} />{/if}
      </div>
    {:else}
      <!-- Its icon, bare, beside its title; the line under them starts at the panel's edge, as the content does. -->
      <div class="flex items-start gap-3">
        <h2 id={heading} class="flex min-w-0 flex-1 items-center gap-2.5 font-semibold {about ? 'text-[1.625rem] leading-tight tracking-[-0.025em]' : 'text-xl tracking-[-0.02em]'}">
          {@render heading_()}
        </h2>
        {#if !inPlace}<Button variant="ghost" size="sm" icon={ICONS.close} label={t('common.close')} class="-mr-2 -mt-1" onclick={() => (open = false)} />{/if}
      </div>
      {#if subtitle}<p id="{heading}-sub" class="{about ? 'mt-2' : 'mt-1.5'} text-sm text-muted">{subtitle}</p>{/if}
    {/if}
    {@render children()}
    </div>
  {/if}
</dialog>
