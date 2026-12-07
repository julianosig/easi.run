<script lang="ts">
  // The administrator's agent tokens: create one (shown once, to copy), list them, let one start sessions with
  // Developer tools, and revoke one, which stops every session it started.
  import { ICONS } from './icons.ts';
  import { i18n, type Said, t } from '../i18n/index.svelte.ts';
  import PageHeader from './PageHeader.svelte';
  import { api, copyText, formatTime, statusOf, type TokenInfo } from './api.ts';
  import { requests } from './requests.svelte.ts';
  import Dialog from './Dialog.svelte';
  import EmptyState from './EmptyState.svelte';
  import Icon from './Icon.svelte';
  import { initials } from './listed.ts';
  import { tick } from 'svelte';
  import { focusRing, pill, pillBlue, pillQuiet } from './ui.ts';
  import PillField from './PillField.svelte';
  import Skeleton from './Skeleton.svelte';

  let { onLogin }: { onLogin: () => void } = $props();
  let tokens: TokenInfo[] | null = $state(null);
  let name = $state('');
  let created: { name: string; token: string } | null = $state(null);
  let copied = $state(false);
  let busy = $state(false);
  let error: Said | null = $state(null);
  /** The new token's dialog (its name, then the token to copy), and what went wrong in it. */
  let creating = $state(false);
  let createError: Said | null = $state(null);
  let copyButton: HTMLButtonElement | undefined = $state();
  const page = requests(() => onLogin());

  /** How many token lists have been shown: one shown since a change began says what the server holds now. */
  let shownLists = 0;
  /** A DevTools change said as failed, by token and what was asked: a list shown later that holds it clears that. */
  let doubted: { id: string; devtools: boolean; said: Said } | null = null;
  /** What a reading of the list that failed said: a list shown later clears it. */
  let unread: Said | null = null;
  /** The latest reading asked for: only its answer shows, checked in the same step that shows it. */
  let listTurn = 0;
  /** Reads the tokens again, and shows them when they are a list and still the latest asked for. */
  async function load() {
    const mine = ++listTurn;
    try {
      const listed = await api<{ tokens: TokenInfo[] }>('GET', '/api/tokens');
      if (mine !== listTurn || !page.alive()) return;
      const rows = listed?.tokens;
      if (Array.isArray(rows) && rows.every((t) => typeof t?.id === 'string' && typeof t.devtools === 'boolean')) {
        tokens = rows;
        shownLists++;
        if (unread && error === unread) error = null;
        unread = null;
        if (doubted && error === doubted.said && rows.some((t) => t.id === doubted?.id && t.devtools === doubted.devtools)) {
          error = null;
          doubted = null;
        }
      } else {
        // An answer that is no list: the server's failure, said as one.
        page.fail({ status: 502, body: {} }, (said) => (error = unread = said));
      }
    } catch (e) {
      if (mine === listTurn) page.fail(e, (said) => (error = unread = said));
    }
  }
  $effect(() => {
    load();
  });

  async function create(event: SubmitEvent) {
    event.preventDefault();
    busy = true;
    createError = null;
    copied = false;
    try {
      const made = await api<TokenInfo & { token: string }>('POST', '/api/tokens', { name });
      if (!page.alive()) return;
      created = { name: made.name, token: made.token };
      name = '';
      load();
      // The form went with the focus in it: on to the token's Copy.
      await tick();
      copyButton?.focus();
    } catch (e) {
      page.fail(e, (said) => (createError = said));
    }
    busy = false;
  }

  /** What a refused copy says; a copy that worked afterwards takes it away. */
  const copyRefused: Said = () => t('agents.created.refused');
  async function copy() {
    const shown = created;
    if (!shown) return;
    const worked = await copyText(shown.token);
    // Another token's dialog (or none) by now: this copy's outcome is not that token's.
    if (created !== shown) return;
    copied = worked;
    if (!copied) createError = copyRefused;
    else if (createError === copyRefused) createError = null;
  }

  async function revoke(token: TokenInfo) {
    if (!confirm(t('agents.revoke.confirm', { name: token.name }))) return;
    error = null;
    await api('DELETE', `/api/tokens/${token.id}`).catch((e: unknown) => page.fail(e, (said) => (error = said)));
    load();
  }

  /** The tokens whose Developer tools switch waits for the server's answer: one change at a time each, so what shows is
   * what the server last confirmed. */
  let changing: string[] = $state([]);
  /** Lets `token` start sessions with Developer tools, or no longer: shown as the server answers, which a refusal leaves
   * as it was. */
  async function allowDevtools(token: TokenInfo, on: boolean) {
    error = null;
    changing = [...changing, token.id];
    // On the list as it is now: a reload meanwhile replaced the one this change began on.
    const show = (devtools: boolean) => {
      const shown = tokens?.find((t) => t.id === token.id);
      if (shown) shown.devtools = devtools;
    };
    let confirmed = false;
    const listsBefore = shownLists;
    // Why it may not have gone as asked, said only once what the server holds is known (or cannot be).
    let failure: unknown = { status: 502, body: {} };
    try {
      const changed = await api<TokenInfo>('PUT', `/api/tokens/${token.id}`, { devtools: on });
      // Only an answer for this token, with a yes or no, says what it now is.
      confirmed = changed?.id === token.id && typeof changed.devtools === 'boolean';
      if (confirmed) show(changed.devtools);
    } catch (e) {
      if (statusOf(e) === 401) {
        changing = changing.filter((id) => id !== token.id);
        return page.fail(e, () => {});
      }
      failure = e;
    }
    // Read again: a list asked for before the change was saved never shows once it answers. Unconfirmed, and with no
    // list shown since to say otherwise, it shows as it was before.
    await load();
    // Unconfirmed: a list shown since says what the server holds, and only one that is not as asked is a failure;
    // with none, it shows as it was before, and is said.
    const now = tokens?.find((t) => t.id === token.id)?.devtools;
    if (!confirmed && shownLists === listsBefore) show(!on);
    if (!confirmed && (shownLists === listsBefore || now !== on)) {
      page.fail(failure, (said) => {
        error = said;
        // Only a list that holds what was asked answers this doubt.
        doubted = { id: token.id, devtools: on, said };
      });
    }
    changing = changing.filter((id) => id !== token.id);
  }

  const when = (seconds: number) => formatTime(seconds, i18n.locale);
  /** The day alone, in this language's short form: what a glance needs of when a token was last used. */
  const day = (seconds: number) => new Intl.DateTimeFormat(i18n.locale, { dateStyle: 'medium' }).format(new Date(seconds * 1000));
  function newToken() {
    created = null;
    createError = null;
    creating = true;
  }
  // The token is shown once, in its dialog: closed, it goes from the page too.
  $effect(() => {
    if (!creating) created = null;
  });
</script>

{#snippet connect()}
  {t('agents.mcp.before')} <code class="rounded-md bg-paper px-1.5 py-0.5 font-mono text-[13px] text-ink">/mcp</code>{t('agents.mcp.after')}
{/snippet}

<PageHeader icon={ICONS.agents} title={t('agents.title')} subtitle={t('agents.subtitle')} add={tokens ? { label: t('agents.new'), onclick: newToken } : undefined} />

<p class="mt-6 font-semibold text-bad empty:hidden" role="alert">{error?.()}</p>

{#if tokens === null}
  {#if !error}<Skeleton said={t('agents.loading')} />{/if}
{:else if tokens.length === 0}
  <EmptyState points={[t('agents.empty.watch'), t('agents.empty.revoke'), connect]} />
{:else}
  <!-- One quiet card per token: its monogram, its name and, in small capitals under it, when it was last used (its creation
       on hover); on the right, Developer tools as a small switch that says what it allows on hover, then revoking. -->
  <ul class="mt-8 grid gap-2">
    {#each tokens as token (token.id)}
      <li class="flex items-center gap-4 rounded-2xl bg-card px-4 py-3">
        <!-- Its monogram, as the sidebar marks a session, with a dot for how it stands: used, never used, or a revoke to
             finish. -->
        <span class="relative grid size-9 shrink-0 place-items-center rounded-lg bg-paper text-[11px] font-bold uppercase tracking-wide text-ink ring-1 ring-line/60" aria-hidden="true"
          >{initials(token.name)}<span class="absolute -right-1 -top-1 size-2.5 rounded-full ring-2 ring-card {token.revoked ? 'bg-bad' : token.last_used ? 'bg-good' : 'bg-line'}"></span></span
        >
        <span class="min-w-0 flex-1" title={token.revoked ? undefined : t('agents.token.created', { when: when(token.created) })}>
          <span class="block truncate text-[15px] font-semibold tracking-[-0.01em]">{token.name}</span>
          <span class="mt-0.5 block truncate font-mono text-[10.5px] font-semibold uppercase tracking-[0.1em] {token.revoked ? 'text-bad' : 'text-muted'}"
            >{#if token.revoked}{t('agents.token.unfinished')} · {t('agents.token.finish')}{:else if token.last_used}{t('agents.token.used', { when: day(token.last_used) })}{:else}{t('agents.token.unused')}{/if}</span
          >
        </span>
        {#if !token.revoked}
          <span class="relative flex shrink-0 items-center">
            <button
              type="button"
              role="switch"
              aria-checked={token.devtools}
              aria-label={t('agents.token.devtools')}
              aria-describedby="devtools-help-{token.id}"
              class="peer flex items-center gap-2 rounded-full py-1.5 pl-2.5 pr-1.5 text-xs font-semibold transition {token.devtools ? 'text-ink' : 'text-muted hover:text-ink'} disabled:opacity-50 {focusRing}"
              disabled={changing.includes(token.id)}
              onclick={() => {
                token.devtools = !token.devtools;
                void allowDevtools(token, token.devtools);
              }}
            >
              <Icon d={ICONS.devtools} class="size-4 {token.devtools ? 'text-accent' : ''}" />
              <span class="relative h-5 w-9 rounded-full transition-colors {token.devtools ? 'bg-accent' : 'bg-line'}" aria-hidden="true"
                ><span class="absolute top-0.5 size-4 rounded-full bg-white shadow transition-[left] {token.devtools ? 'left-[18px]' : 'left-0.5'}"></span></span
              >
            </button>
            <span
              id="devtools-help-{token.id}"
              role="tooltip"
              class="pointer-events-none invisible absolute right-0 top-full z-20 mt-2 w-64 rounded-xl bg-paper p-3 text-xs leading-snug text-ink opacity-0 shadow-lg ring-1 ring-line transition-opacity peer-hover:visible peer-hover:opacity-100 peer-focus-visible:visible peer-focus-visible:opacity-100"
              ><span class="block font-semibold">{t('agents.token.devtools')}</span>{t('agents.token.devtools.help')}</span
            >
          </span>
        {/if}
        <button
          type="button"
          class="grid size-8 shrink-0 place-items-center rounded-lg text-muted transition hover:bg-bad/10 hover:text-bad {focusRing}"
          aria-label={t('agents.revoke', { name: token.name })}
          title={t('agents.revoke', { name: token.name })}
          onclick={() => revoke(token)}><Icon d={ICONS.delete} class="size-4" /></button
        >
      </li>
    {/each}
  </ul>
{/if}

<Dialog
  title={created ? t('agents.created.title') : t('agents.create.title')}
  icon={created ? ICONS.token : ICONS.agents}
  subtitle={created ? t('agents.created.subtitle') : t('agents.create.subtitle')}
  bind:open={() => creating, (on) => busy || (creating = on)}
>
  {#if created}
    <p class="mt-5 text-sm font-semibold">{t('agents.created.copyNow', { name: created.name })}</p>
    <code class="mt-2 block select-all break-all rounded-xl bg-wash px-4 py-3 font-mono text-sm">{created.token}</code>
    <p class="mt-3 text-sm font-semibold text-bad empty:hidden" role="alert">{createError?.()}</p>
    <!-- The new design's pills: copying quiet, Done the thing to do. -->
    <div class="mt-6 flex justify-end gap-2">
      <button type="button" class="{pill} {pillQuiet} px-5" bind:this={copyButton} onclick={copy}><Icon d={copied ? ICONS.check : ICONS.copy} class="size-4" />{copied ? t('agents.copied') : t('agents.copy')}</button>
      <button type="button" class="{pill} {pillBlue} px-5" onclick={() => (creating = false)}><Icon d={ICONS.check} class="size-4" />{t('agents.created.done')}</button>
    </div>
  {:else}
    <!-- As the chat's account is asked for: the field alone, its examples typed out in it, then Cancel and Create. -->
    <form class="mt-5" onsubmit={create}>
      <PillField icon={ICONS.name} label={t('agents.create.name')} examples={t('agents.create.name.examples').split('|')} id="token-name" type="text" autocomplete="off" required bind:value={name} />
      <p class="mt-4 text-sm font-semibold text-bad empty:hidden" role="alert">{createError?.()}</p>
      <div class="mt-5 flex justify-end gap-2">
        <button type="button" class="{pill} {pillQuiet} pl-4 pr-5" disabled={busy} onclick={() => (creating = false)}
          ><Icon d={ICONS.back} class="size-4 transition group-enabled:group-hover:-translate-x-0.5" />{t('agents.create.cancel')}</button
        >
        <button type="submit" class="{pill} {pillBlue} pl-5 pr-4" disabled={busy}>{t('agents.create.submit')}<Icon d={ICONS.next} class="size-4 transition group-enabled:group-hover:translate-x-0.5" /></button>
      </div>
    </form>
  {/if}
</Dialog>
