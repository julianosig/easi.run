<script lang="ts">
  // Which account opens a session's chat (admin/src/chat.rs): picking one is all the first dialog asks. Another adds an
  // account, its provider and then its email, and opens it; each signs in inside its own terminal the first time. With no
  // account yet, that is the one that opens. A third removes them. With a chat open (`current`), picking another
  // account ends that chat and opens the other one in its place: in the session's same folder, where the first one's
  // files and conversations are.
  import { t, type Said } from '../i18n/index.svelte.ts';
  import { api, type ChatAccount, type ChatInfo } from './api.ts';
  import Button from './Button.svelte';
  import Dialog from './Dialog.svelte';
  import { errorOf } from './errors.ts';
  import { ICONS } from './icons.ts';
  import Icon from './Icon.svelte';
  import PillField from './PillField.svelte';
  import ProductLogo from './ProductLogo.svelte';
  import { focusRing, pill, pillBlue, pillQuiet } from './ui.ts';

  let {
    id,
    open = $bindable(false),
    current = null,
    onStarted,
    onStopped = () => {},
  }: {
    id: string;
    open?: boolean;
    /** The account of the chat the session has, when this switches to another. */
    current?: string | null;
    onStarted: (chat: ChatInfo) => void;
    /** The chat the session had was ended, before the other one opens. */
    onStopped?: () => void;
  } = $props();

  let accounts: ChatAccount[] = $state([]);
  let loaded = $state(false);
  let error: Said | null = $state(null);
  let starting: string | null = $state(null);
  let adding = $state(false);
  let managing = $state(false);
  let email = $state('');
  /** The provider of the account being added: its email is asked once this is picked. */
  let product: ChatInfo['product'] | null = $state(null);
  let emailField: HTMLInputElement | undefined = $state();
  /** A list of the dialogs': its entries one under another, no lines between, their marks in line with the title's. */
  const RULED = '-mx-3 mt-5 grid gap-1';
  /** Each program, its maker, and the account a person signs in to it with. */
  const PROVIDERS = [
    { id: 'codex', maker: 'OpenAI', service: 'ChatGPT' },
    { id: 'claude', maker: 'Anthropic', service: 'Claude' },
    { id: 'agy', maker: 'Google', service: 'Google' },
    { id: 'muse', maker: 'Meta', service: 'Meta' },
  ] as const;
  const picked = $derived(PROVIDERS.find((each) => each.id === product));
  /** Whether there is a choice to show: not under another dialog, where it would come back on top as accounts change. */
  const picking = $derived(open && loaded && accounts.length > 0 && !adding && !managing);
  const fieldId = $props.id();
  // The sidebar's choices close it whole, whichever of its dialogs shows (Dialog.svelte, `closeDialogs`): the picker
  // under the one shown would otherwise come back as that one closes.
  $effect(() => {
    if (!open) return;
    const shut = () => ((adding = false), (managing = false), (open = false));
    addEventListener('easi-close-dialogs', shut);
    return () => removeEventListener('easi-close-dialogs', shut);
  });

  /** Which showing of the Add form is open: an answer to one left since (back to the list, or closed), arriving late,
   * changes nothing. */
  let addForm = 0;
  $effect(() => {
    if (!adding) {
      addForm += 1;
      product = null;
      email = '';
    }
  });
  $effect(() => {
    if (product) emailField?.focus();
  });

  /** Which opening of the picker is showing: an answer read for an earlier one, arriving late, changes nothing. */
  let opening = 0;
  /** Reads the accounts; false when the picker closed, or closed and opened again, before the answer came. */
  const read = async () => {
    const asked = opening;
    try {
      const listed = (await api<{ accounts: ChatAccount[] }>('GET', '/api/chat-accounts')).accounts;
      if (asked !== opening || !open) return false;
      accounts = listed;
    } catch (e) {
      if (asked !== opening || !open) return false;
      error = errorOf(e);
    }
    return true;
  };
  $effect(() => {
    if (open) {
      opening += 1;
      error = null;
      loaded = false;
      void read().then((current) => {
        // Closed meanwhile (the sidebar chose something), or opened again since: a late answer opens nothing.
        if (!current) return;
        loaded = true;
        if (accounts.length === 0) adding = true;
      });
    }
  });

  /** Adds the account and opens it here: signing in happens in its terminal. */
  async function connect(e: SubmitEvent) {
    e.preventDefault();
    error = null;
    const [asked, form, chose] = [opening, addForm, product];
    // Left meanwhile (back to the programs or the list, the picker closed by the sidebar, or opened again): the account
    // is added, if it was, and nothing else changes, the form now showing included.
    const left = () => asked !== opening || form !== addForm || chose !== product || !open || !adding;
    try {
      const account = await api<ChatAccount>('POST', '/api/chat-accounts', { name: email, product });
      if (left()) return;
      email = '';
      if (!(await read()) || left()) return;
      await start(account);
    } catch (failure) {
      if (!left()) error = errorOf(failure);
    }
  }

  async function remove(account: ChatAccount) {
    // Antigravity and Muse Code keep their conversations in the account's home, which goes with it.
    const home = account.product === 'agy' || account.product === 'muse';
    if (!confirm(t(home ? 'chat.remove.confirm.home' : 'chat.remove.confirm', { name: account.name }))) return;
    error = null;
    try {
      await api('DELETE', `/api/chat-accounts/${account.id}`);
      if ((await read()) && accounts.length === 0) {
        managing = false;
        adding = true;
      }
    } catch (failure) {
      error = errorOf(failure);
    }
  }

  async function start(account: ChatAccount) {
    error = null;
    starting = account.id;
    try {
      // The chat the session has ends first: a session has one. Told at once, so its terminal is gone before the
      // other one's opens and its end is not taken for the new chat's.
      if (current !== null) {
        await api('DELETE', `/api/sessions/${id}/chat`);
        onStopped();
      }
      const { chat } = await api<{ chat: ChatInfo }>('POST', `/api/sessions/${id}/chat`, { account: account.id });
      open = false;
      adding = false;
      onStarted(chat);
    } catch (failure) {
      error = errorOf(failure);
    } finally {
      starting = null;
    }
  }
</script>

<!-- Each list as the form's rows read: a column of entries, no boxes and no lines, each its program's mark, its name,
     and below it in small capitals what it is. -->
{#snippet mark(product: ChatInfo['product'])}
  <span class="grid size-10 shrink-0 place-items-center rounded-xl bg-wash ring-1 ring-line/60"><ProductLogo {product} /></span>
{/snippet}
{#snippet words(name: string, label: string)}
  <span class="min-w-0 flex-1">
    <span class="block truncate text-[15px] font-semibold tracking-[-0.01em] transition-colors group-enabled:group-hover:text-accent">{name}</span>
    <span class="mt-0.5 block truncate font-mono text-[10.5px] font-semibold uppercase tracking-[0.1em] text-muted">{label}</span>
  </span>
{/snippet}
{#snippet choice(product: ChatInfo['product'], name: string, label: string, pick: () => void, disabled = false)}
  <li>
    <button type="button" class="group flex w-full cursor-pointer items-center gap-4 rounded-xl px-3 py-2.5 text-left transition-colors enabled:hover:bg-wash disabled:cursor-default disabled:opacity-60 {focusRing}" {disabled} onclick={pick}>
      {@render mark(product)}
      {@render words(name, label)}
      <Icon d={ICONS.next} class="size-4 shrink-0 text-muted transition group-enabled:group-hover:translate-x-0.5 group-enabled:group-hover:text-accent" />
    </button>
  </li>
{/snippet}

<!-- Which account, the program picked named in the question with its mark before its name, where this language puts it. -->
{#snippet whichAccount()}
  {#if picked}
    {@const [before, after] = t('chat.account.title', { product: '\u0000' }).split('\u0000')}
    <span class="flex min-w-0 flex-wrap items-center gap-x-2">
      {#if before?.trim()}<span>{before.trim()}</span>{/if}
      <span class="inline-flex items-center gap-2 whitespace-nowrap"><ProductLogo product={picked.id} class="size-6" />{t(`chat.product.${picked.id}`)}</span>
      {#if after?.trim()}<span>{after.trim()}</span>{/if}
    </span>
  {/if}
{/snippet}

<Dialog
  title={t(current === null ? 'chat.picker.title' : 'chat.switch.title')}
  icon={current === null ? ICONS.chat : ICONS.replace}
  bind:open={() => picking, (shown) => (open = shown)}
>
  {#if current !== null}
    <p class="mt-2 text-sm text-muted">{t('chat.switch.help')}</p>
  {/if}
  <p class="mt-4 font-semibold text-bad empty:hidden" role="alert">{error?.()}</p>
  <ul class={RULED} aria-label={t('chat.accounts')}>
    {#each accounts as account (account.id)}
      {@render choice(
        account.product,
        account.name,
        `${t(starting === account.id ? 'chat.opening' : `chat.product.${account.product}`)}${account.id === current ? ` · ${t('chat.current')}` : ''}`,
        () => start(account),
        starting !== null || account.id === current,
      )}
    {/each}
  </ul>
  <div class="mt-5 flex justify-end gap-2">
    <button type="button" class="{pill} {pillQuiet} px-4" onclick={() => ((error = null), (managing = true))}><Icon d={ICONS.edit} class="size-4" />{t('chat.manage')}</button>
    <button type="button" class="{pill} {pillBlue} px-4" onclick={() => ((error = null), (adding = true))}><Icon d={ICONS.add} class="size-4" stroke={2.4} />{t('chat.add')}</button>
  </div>
</Dialog>

<Dialog title={t('chat.accounts')} icon={ICONS.chat} bind:open={managing}>
  <p class="mt-4 font-semibold text-bad empty:hidden" role="alert">{error?.()}</p>
  {#if accounts.length > 0}
    <ul class={RULED} aria-label={t('chat.accounts')}>
      {#each accounts as account (account.id)}
        <li class="flex items-center gap-4 px-3 py-2.5">
          {@render mark(account.product)}
          {@render words(account.name, `${t(`chat.product.${account.product}`)}${account.sessions.length ? ` · ${t('chat.inUse')}` : ''}`)}
          <Button variant="ghost" tone="danger" size="sm" icon={ICONS.delete} label={t('chat.remove', { name: account.name })} onclick={() => remove(account)} />
        </li>
      {/each}
    </ul>
  {/if}
</Dialog>

<Dialog
  title={picked ? t('chat.account.title', { product: t(`chat.product.${picked.id}`) }) : t('chat.provider.title')}
  titled={picked ? whichAccount : undefined}
  icon={ICONS.chat}
  subtitle={picked ? t('chat.account.subtitle', { service: picked.service }) : t('chat.provider.subtitle')}
  bind:open={
    () => adding,
    (shown) => {
      adding = shown;
      // With no account to pick from, nothing is left to go back to.
      if (!shown && accounts.length === 0) open = false;
    }
  }
>
  <p class="mt-4 font-semibold text-bad empty:hidden" role="alert">{error?.()}</p>
  {#if product}
    <!-- The email in the forms' own field, then, together on the right, the way back and Connect, the one thing to do. -->
    <form class="mt-5" onsubmit={connect}>
      <PillField
        icon={ICONS.email}
        label={t('chat.add.email')}
        examples={['you@gmail.com', 'name@company.com', 'me@outlook.com']}
        id="{fieldId}-email"
        type="email"
        autocomplete="off"
        maxlength={64}
        required
        bind:ref={emailField}
        bind:value={email}
      />
      <div class="mt-5 flex items-center justify-end gap-2">
        <!-- Two pills of one shape: Back quiet, its arrow before its word; Connect in the brand's blue, its arrow after,
             each arrow nudged its way on hover. -->
        <button
          type="button"
          class="{pill} {pillQuiet} pl-4 pr-5"
          onclick={() => ((product = null), (addForm += 1))}
          ><Icon d={ICONS.back} class="size-4 transition group-hover:-translate-x-0.5" />{t('chat.back')}</button
        >
        <button
          type="submit"
          class="{pill} {pillBlue} pl-5 pr-4"
          disabled={starting !== null}
          >{t(starting ? 'chat.opening' : 'chat.connect')}<Icon d={ICONS.next} class="size-4 transition group-enabled:group-hover:translate-x-0.5" /></button
        >
      </div>
    </form>
  {:else}
    <ul class={RULED}>
      {#each PROVIDERS as provider (provider.id)}
        {@render choice(provider.id, t(`chat.product.${provider.id}`), provider.maker, () => (product = provider.id))}
      {/each}
    </ul>
  {/if}
</Dialog>
