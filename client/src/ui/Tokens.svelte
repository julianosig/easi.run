<script lang="ts">
  // The administrator's agent tokens: create one (shown once, to copy), list them, let one start sessions with
  // Developer tools, and revoke one, which stops every session it started.
  import Button from './Button.svelte';
  import { ICONS } from './icons.ts';
  import { i18n, type Said, t } from '../i18n/index.svelte.ts';
  import { CHIP_TONES, chip, row, rowBadge, rows } from './admin.ts';
  import PageHeader from './PageHeader.svelte';
  import { api, copyText, formatTime, statusOf, type TokenInfo } from './api.ts';
  import { requests } from './requests.svelte.ts';
  import Dialog from './Dialog.svelte';
  import EmptyState from './EmptyState.svelte';
  import Field from './Field.svelte';
  import Icon from './Icon.svelte';
  import { tick } from 'svelte';
  import { field } from './ui.ts';
  import Skeleton from './Skeleton.svelte';
  import Switch from './Switch.svelte';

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
  <ul class="mt-8 {rows}">
    {#each tokens as token (token.id)}
      <li class="flex items-center gap-4 py-3 {row}">
        <span class={rowBadge}><Icon d={ICONS.token} class="size-5" /></span>
        <span class="min-w-0 flex-1">
          <span class="flex flex-wrap items-center gap-x-2 gap-y-1">
            <span class="truncate font-semibold">{token.name}</span>
            {#if token.revoked}<span class="{chip} {CHIP_TONES.bad}">{t('agents.token.unfinished')}</span>{:else if token.last_used}<span class="{chip} {CHIP_TONES.good}">{t('agents.token.used', { when: when(token.last_used) })}</span>{:else}<span class="{chip} {CHIP_TONES.neutral}">{t('agents.token.unused')}</span>{/if}
          </span>
          <span class="mt-1 block text-sm text-muted">{token.revoked ? t('agents.token.finish') : t('agents.token.created', { when: when(token.created) })}</span>
          {#if !token.revoked}
            <span class="-ml-3 mt-1 block max-w-md">
              <Switch dense icon={ICONS.devtools} title={t('agents.token.devtools')} help={t('agents.token.devtools.help')} bind:checked={token.devtools} disabled={changing.includes(token.id)} onchange={(on) => allowDevtools(token, on)} />
            </span>
          {/if}
        </span>
        <Button variant="ghost" tone="danger" size="sm" icon={ICONS.delete} label={t('agents.revoke', { name: token.name })} onclick={() => revoke(token)} />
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
    <div class="mt-6 flex justify-end gap-3">
      <Button icon={copied ? ICONS.check : ICONS.copy} bind:ref={copyButton} onclick={copy}>{copied ? t('agents.copied') : t('agents.copy')}</Button>
      <Button variant="primary" icon={ICONS.check} onclick={() => (creating = false)}>{t('agents.created.done')}</Button>
    </div>
  {:else}
    <form onsubmit={create}>
      <Field icon={ICONS.name} label={t('agents.create.name')} for="token-name" help={t('agents.create.name.help')}>
        <input id="token-name" class={field} type="text" placeholder={t('agents.create.name.placeholder')} required aria-describedby="token-name-help" bind:value={name} />
      </Field>
      <p class="mt-4 text-sm font-semibold text-bad empty:hidden" role="alert">{createError?.()}</p>
      <div class="mt-7 flex justify-end gap-3">
        <Button disabled={busy} onclick={() => (creating = false)}>{t('agents.create.cancel')}</Button>
        <Button variant="primary" icon={ICONS.token} type="submit" disabled={busy}>{t('agents.create.submit')}</Button>
      </div>
    </form>
  {/if}
</Dialog>
