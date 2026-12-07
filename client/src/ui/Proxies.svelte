<script lang="ts">
  // The proxies (egresses, as the API calls them) a session may browse from: connect one (the admin checks it and saves
  // it with where its exit is, in one step, or it is checked first and its time zone and languages picked before it is
  // saved); edit, test or delete one. Each is checked as the page opens, one after
  // another (the server runs only a few checks at once), so its row says whether it works now.
  import Button from './Button.svelte';
  import { ICONS } from './icons.ts';
  import { focusRing } from './ui.ts';
  import { i18n, type Said, t } from '../i18n/index.svelte.ts';
  import { CHIP_TONES, chip, row, rowBadge, rows } from './admin.ts';
  import { api, bodyOf, statusOf } from './api.ts';
  import { requests } from './requests.svelte.ts';
  import Dialog from './Dialog.svelte';
  import Field from './Field.svelte';
  import EmptyState from './EmptyState.svelte';
  import Icon from './Icon.svelte';
  import PageHeader from './PageHeader.svelte';
  import ProxyCheck from './ProxyCheck.svelte';
  import { addressText, type Check, type CheckState, countryName, flagOf, languageName, NAME_PATTERN, type Proxy, type ProxyList, type ProxyOptions, zoneName } from './proxies.ts';
  import { tick } from 'svelte';
  import { field, floatLabel, pill } from './ui.ts';
  import Skeleton from './Skeleton.svelte';

  let { onLogin }: { onLogin: () => void } = $props();

  let proxies: Proxy[] | null = $state(null);
  /** Each proxy's last check here, that one is under way, or that the server was too busy to run it. */
  let checks: Record<string, CheckState> = $state({});
  /** The latest check asked for each proxy: an earlier one's late answer changes nothing. */
  const checkTurn: Record<string, number> = {};
  /** Proxies whose deletion is under way: none of them is checked until it settles. */
  const deleting = new Set<string>();
  let error: Said | null = $state(null);
  /** The dialog: a new proxy (connected and saved in one step), or one being edited. */
  let editing: { proxy: Proxy | null } | null = $state(null);
  /** Bumped as the dialog opens and closes: an answer for an earlier one changes nothing. */
  let turn = 0;
  let name = $state('');
  let address = $state('');
  /** Editing: the URL field is open to replace the proxy's URL (closed, the URL it has now stays). */
  let changing = $state(false);
  /** An edited proxy's time zone and languages, picked from what the admin offers. */
  let timezone = $state('');
  let languages: string[] = $state([]);
  let options: ProxyOptions | null = $state(null);
  /** A new proxy's address checked before it is saved, and that check: passed, its time zone and languages are picked
   * here (as its exit suggests at first), and saved with it while the address stays the one checked. */
  let draft: CheckState | null = $state(null);
  let draftFor = $state('');
  /** The latest draft check asked for: an earlier one's late answer changes nothing. */
  let draftTurn = 0;
  /** As locale::MAX_LANGUAGES: the most languages a proxy keeps. */
  const MAX_LANGUAGES = 8;
  /** A language tag of the forms browsers send (`pt`, `pt-BR`, `zh-Hant-TW`, `es-419`), as locale::valid_language. */
  const TAG = /^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8}){0,2}$/;
  let otherLanguage = $state('');
  let saving = $state(false);
  /** Why the last connect or save failed: a check's code in plain words, or what the admin's refusal says. */
  let dialogError: Said | null = $state(null);
  /** Said a moment after a proxy is connected. */
  let toast: Said | null = $state(null);
  let toastTimer: ReturnType<typeof setTimeout> | undefined;
  $effect(() => () => clearTimeout(toastTimer));
  const page = requests(() => onLogin());
  const alive = page.alive;
  const failed = (e: unknown, where: (said: Said) => void = (said) => (error = said)) => page.fail(e, where);

  /** The latest load's checks: an earlier one's stop. */
  let scan = 0;
  async function load() {
    const mine = ++scan;
    try {
      const listed = await page.latest(() => api<ProxyList>('GET', '/api/egresses'));
      if (!listed || !alive()) return;
      const list = listed.egresses;
      proxies = list;
      // One at a time: all at once, most would find the server busy.
      for (const p of list) {
        if (!alive() || mine !== scan) return;
        if (!(p.id in checks)) await check(p);
      }
    } catch (e) {
      failed(e);
    }
  }
  $effect(() => {
    load();
  });

  /** Checks a saved proxy now; its row shows the answer. */
  async function check(p: Proxy) {
    if (deleting.has(p.id)) return;
    const mine = (checkTurn[p.id] = (checkTurn[p.id] ?? 0) + 1);
    checks[p.id] = 'checking';
    try {
      const answer = await api<Check>('POST', `/api/egresses/${p.id}/check`);
      if (alive() && checkTurn[p.id] === mine) checks[p.id] = answer;
    } catch (e) {
      // A later check (or a save's) has the say; a proxy deleted meanwhile has none.
      if (!alive() || checkTurn[p.id] !== mine || !proxies?.some((q) => q.id === p.id)) return;
      if (statusOf(e) === 503) return void (checks[p.id] = 'busy');
      delete checks[p.id];
      failed(e);
    }
  }
  /** A check's pass as the save answered it, which no earlier check may overwrite. */
  function passed(saved: Proxy & { latency_ms?: number }) {
    checkTurn[saved.id] = (checkTurn[saved.id] ?? 0) + 1;
    if (typeof saved.latency_ms === 'number') checks[saved.id] = { ok: true, latency_ms: saved.latency_ms };
    else void check(saved);
  }

  function open(proxy: Proxy | null) {
    turn++;
    name = proxy?.name ?? '';
    address = '';
    changing = false;
    timezone = proxy?.timezone ?? '';
    languages = proxy ? [...proxy.languages] : [];
    dialogError = null;
    saving = false;
    draft = null;
    draftFor = '';
    otherLanguage = '';
    editing = { proxy };
    // Editing picks the time zone and languages from what the admin offers.
    if (proxy) loadOptions();
  }

  function loadOptions() {
    if (options) return;
    const mine = turn;
    api<ProxyOptions>('GET', '/api/egresses/options').then(
      (o) => (options = o),
      (e: unknown) => {
        if (alive() && mine === turn) failed(e, (said) => (dialogError = said));
      },
    );
  }

  /** Checks the new proxy's address without saving it; passed, its exit's time zone and languages are suggested. */
  async function checkDraft() {
    const mine = turn;
    const asked = ++draftTurn;
    const proxy = typed;
    draft = 'checking';
    draftFor = proxy;
    dialogError = null;
    try {
      const answer = await api<Check>('POST', '/api/egresses/check', { proxy });
      if (!alive() || mine !== turn || asked !== draftTurn) return;
      draft = answer;
      if (answer.ok) {
        if (answer.suggested) ({ timezone, languages } = { timezone: answer.suggested.timezone, languages: [...answer.suggested.languages] });
        loadOptions();
      }
    } catch (e) {
      if (!alive() || mine !== turn || asked !== draftTurn) return;
      if (statusOf(e) === 503) return void (draft = 'busy');
      draft = null;
      failed(e, (said) => (dialogError = said));
    }
  }

  /** Closes the dialog; the address typed, which holds the proxy's password, goes with it. */
  function close() {
    turn++;
    editing = null;
    address = '';
    draft = null;
    draftFor = '';
    saving = false;
  }

  function addLanguage(tag: string) {
    if (tag && !languages.includes(tag) && languages.length < MAX_LANGUAGES) languages = [...languages, tag];
  }
  /** The admin's offered language a typed text names, by its tag or its name, if it names one. */
  function offered(text: string): string | undefined {
    const typed = text.trim().toLowerCase();
    if (!typed) return undefined;
    return (options?.languages ?? []).find((l) => l.tag.toLowerCase() === typed || languageName(l.tag, i18n.locale, options?.languages).toLowerCase() === typed)?.tag;
  }
  /** The time zones offered under its field: all of them as it is opened, then those whose names have what is typed. */
  let zoneOpen = $state(false);
  let zoneActive = $state(0);
  let zoneTyped = $state(false);
  /** Moved through with the arrows: Enter then takes the one they reached, not otherwise in a field left as it was. */
  let zoneMoved = $state(false);
  const zones = $derived.by(() => {
    const all = options?.timezones ?? [];
    const typed = timezone.trim().toLowerCase();
    if (!zoneTyped || typed === '') return all;
    return all
      .map((z) => ({ z, rank: rankOf(typed, zoneName(z), z) }))
      .filter((each) => each.rank < 3)
      .sort((a, b) => a.rank - b.rank)
      .map((each) => each.z);
  });
  /** How well what is typed names an option, for its place in a list (lower first; 3 is not at all): its name or code
   *  starting so, then one of its name's words (or code's parts) starting so, then anywhere in them. */
  function rankOf(typed: string, name: string, code: string): number {
    if (typed === '') return 0;
    const n = name.toLowerCase();
    const c = code.toLowerCase();
    if (n === typed || c === typed) return -1;
    if (n.startsWith(typed) || c.startsWith(typed)) return 0;
    if ([...n.split(/[\s()/_-]+/), ...c.split(/[/_-]+/)].some((word) => word.startsWith(typed))) return 1;
    return n.includes(typed) || c.includes(typed) ? 2 : 3;
  }
  /** The suggestions under the tag field: the offered languages not yet in it whose name or tag has what is typed, then
   *  a well-formed tag typed that none of them is. */
  let suggesting = $state(false);
  let active = $state(0);
  const suggestions = $derived.by(() => {
    const typed = otherLanguage.trim().toLowerCase();
    const offer = (options?.languages ?? [])
      .filter((l) => !languages.includes(l.tag))
      .map((l) => ({ tag: l.tag, name: languageName(l.tag, i18n.locale, options?.languages) }))
      .map((l) => ({ ...l, rank: rankOf(typed, l.name, l.tag) }))
      .filter((l) => l.rank < 3)
      .sort((a, b) => a.rank - b.rank)
      .map(({ tag, name }) => ({ tag, name }));
    const own = otherLanguage.trim();
    if (TAG.test(own) && !languages.includes(own) && !offer.some((l) => l.tag.toLowerCase() === own.toLowerCase())) {
      // A well-formed tag typed whole that names a language (`por`, `fi-FI`) is what was meant, ahead of the names
      // that only start so; one that names none (`sp`) comes last.
      const name = languageName(own, i18n.locale, options?.languages);
      if (name.toLowerCase() !== own.toLowerCase()) offer.unshift({ tag: own, name });
      else offer.push({ tag: own, name });
    }
    return offer;
  });
  function choose(tag: string) {
    addLanguage(tag);
    otherLanguage = '';
    active = 0;
  }
  /** The typed language into the tags: an offered one by its tag or name, or any well-formed tag; else it stays typed. */
  function take() {
    const tag = offered(otherLanguage) ?? (TAG.test(otherLanguage.trim()) ? otherLanguage.trim() : undefined);
    if (!tag) return;
    addLanguage(tag);
    otherLanguage = '';
  }

  const typed = $derived(address.trim());
  /** The new proxy's address passed its check as it is typed now: its time zone and languages are picked here. */
  const checked = $derived.by(() => {
    const open: { proxy: Proxy | null } | null = editing;
    const found: CheckState | null = draft;
    return open !== null && open.proxy === null && typed !== '' && draftFor === typed && found !== null && found !== 'checking' && found !== 'busy' && found.ok;
  });
  const canSave = $derived.by(() => !saving && name.trim() !== '' && languages.length <= MAX_LANGUAGES && (editing?.proxy ? languages.length > 0 : typed !== '' && (!checked || languages.length > 0)));

  /**
   * Connects a new proxy, or saves an edited one: the admin checks a new address first and saves only when it passes,
   * with where its exit is; a failed check comes back with its reason, and the dialog stays as it was.
   */
  async function save(event: SubmitEvent) {
    event.preventDefault();
    if (!canSave) return;
    const target = editing?.proxy ?? null;
    const mine = turn;
    const body: Record<string, unknown> = { name: name.trim() };
    if (typed !== '') body.proxy = typed;
    if (target || checked) {
      body.timezone = timezone;
      body.languages = languages;
    }
    saving = true;
    dialogError = null;
    try {
      const saved = target
        ? await api<Proxy & { latency_ms?: number }>('PATCH', `/api/egresses/${target.id}`, body)
        : await api<Proxy & { latency_ms?: number }>('POST', '/api/egresses', body);
      if (!alive() || mine !== turn) return;
      // The address saved, not the field now (it can have been cleared meanwhile), says whether the check is new.
      if (!target || body.proxy !== undefined) passed(saved);
      close();
      if (!target) {
        const { name, country: code, country_name: english } = saved;
        toast = () => {
          const country = countryName(code, english, i18n.locale);
          return country ? t('proxies.connected.from', { name, country }) : t('proxies.connected', { name });
        };
        clearTimeout(toastTimer);
        toastTimer = setTimeout(() => (toast = null), 4000);
      }
      load();
    } catch (e) {
      if (!alive() || mine !== turn) return;
      saving = false;
      // A check that failed comes back as a refusal by its code, said as any other (a lapsed login goes to the login).
      if (statusOf(e) === 503) dialogError = () => t('proxies.save.busy');
      else failed(e, (said) => (dialogError = said));
    }
  }

  async function remove(p: Proxy) {
    if (!confirm(t('proxies.delete.confirm', { name: p.name }))) return;
    error = null;
    // A check of it under way says nothing now; kept, it is checked again as the list comes back.
    checkTurn[p.id] = (checkTurn[p.id] ?? 0) + 1;
    deleting.add(p.id);
    try {
      await api('DELETE', `/api/egresses/${p.id}`);
    } catch (e) {
      delete checks[p.id];
      // The sessions that hold it, by their ids.
      const using = bodyOf(e).sessions;
      if (statusOf(e) === 409 && Array.isArray(using)) {
        error = () => t('proxies.delete.inUse', { count: using.length, name: p.name });
      } else failed(e);
    } finally {
      deleting.delete(p.id);
    }
    load();
  }

  const PIN = ICONS.proxies;
</script>

<PageHeader icon={PIN} title={t('proxies.title')} subtitle={t('proxies.subtitle')} add={proxies ? { label: t('proxies.add'), onclick: () => open(null) } : undefined} />

<p class="mt-6 font-semibold text-bad empty:hidden" role="alert">{error?.()}</p>

{#if proxies === null}
  {#if !error}<Skeleton said={t('proxies.loading')} />{/if}
{:else if proxies.length === 0}
  <EmptyState points={[t('proxies.empty.checked'), t('proxies.empty.around')]} />
{:else}
  <ul class="mt-10 {rows}">
    {#each proxies as p (p.id)}
      {@const state = checks[p.id]}
      <li class="flex items-center gap-4 py-3 {row}">
        <span class={rowBadge}><Icon d={PIN} class="size-[18px]" /></span>
        <span class="min-w-0 flex-1">
          <span class="block truncate font-semibold">{p.name}</span>
          <span class="mt-1 flex flex-wrap items-center gap-1.5 text-sm text-muted">
            <!-- Its check, pressed to test it again: one button through every state, so focus stays on it, and what the
                 check finds is announced. -->
            <button
              class="rounded-full {focusRing}"
              type="button"
              title={t('proxies.proxy.test', { name: p.name })}
              aria-busy={state === 'checking'}
              onclick={() => state !== 'checking' && check(p)}
            >
              <span aria-live="polite">{#if state}<ProxyCheck {state} checking={t('proxies.check.checking')} passed={(latency, exit) => (exit ? t('proxies.check.passed.exit', { exit, latency }) : t('proxies.check.passed', { latency }))} />{:else}<span class="{chip} {CHIP_TONES.neutral}">{t('proxies.proxy.untested')}</span>{/if}</span><span class="sr-only">{t('proxies.proxy.test', { name: p.name })}</span>
            </button>
            <!-- A check that found the exit says where it is and its address already. -->
            {#if !(state && typeof state === 'object' && state.ok && state.exit)}
              <span class="{chip} {CHIP_TONES.neutral}">{#if flagOf(p.country)}<span aria-hidden="true">{flagOf(p.country)}</span>{:else}<Icon d={ICONS.website} class="size-3" />{/if}{countryName(p.country, p.country_name, i18n.locale) ?? zoneName(p.timezone)}</span>
              <span class="font-mono text-[13px]">{addressText(p)}</span>
            {/if}
            {#if p.in_use > 0}<span class="{chip} {CHIP_TONES.accent}">{t('proxies.proxy.inUse', { count: p.in_use })}</span>{/if}
          </span>
        </span>
        <span class="flex shrink-0 gap-1">
          <Button variant="ghost" tone="accent" size="sm" icon={ICONS.edit} label={t('proxies.proxy.edit', { name: p.name })} onclick={() => open(p)} />
          <Button variant="ghost" tone="danger" size="sm" icon={ICONS.delete} label={t('proxies.proxy.delete', { name: p.name })} onclick={() => remove(p)} />
        </span>
      </li>
    {/each}
  </ul>
{/if}

{#if toast}<p class="fixed bottom-5 left-1/2 z-40 -translate-x-1/2 rounded-full bg-void px-4 py-2 text-sm font-semibold text-white shadow-lg" role="status">{toast()}</p>{/if}

<Dialog
  title={editing?.proxy ? t('proxies.edit.title', { name: editing.proxy.name }) : t('proxies.add.title')}
  icon={PIN}
  subtitle={editing?.proxy ? t('proxies.edit.subtitle') : t('proxies.add.subtitle')}
  bind:open={() => editing !== null, (on) => !on && !saving && close()}
>
  <form onsubmit={save}>
    <Field icon={ICONS.name} label={t('proxies.name')} for="proxy-name" quiet help={t('proxies.name.help')}>
      <input id="proxy-name" class={field} type="text" maxlength="32" pattern={NAME_PATTERN} title={t('proxies.name.rule')} autocapitalize="none" spellcheck="false" placeholder={t('proxies.name.placeholder')} required aria-describedby="proxy-name-help" bind:value={name} />
    </Field>
    {#if editing?.proxy && !changing}
      {@const now = `${editing.proxy.scheme}://${addressText(editing.proxy)}`}
      <!-- The URL it has now, kept unless the person changes it: shaped as the fields around it, read-only, its name for
           a screen reader alone, with Change inside it at its end. -->
      <div class="mt-9">
        <div class="group relative flex min-h-14 items-center gap-3 rounded-full bg-field pb-2 pl-5 pr-2 pt-3 ring-1 ring-line">
          <span class={floatLabel} aria-hidden="true">{t('proxies.address')}</span>
          <Icon d={ICONS.link} class="size-4 shrink-0 text-muted" />
          <span class="sr-only">{t('proxies.address')}:</span>
          <span class="min-w-0 flex-1 truncate font-mono text-sm text-ink">{now}</span>
          <button class="{pill} shrink-0 px-4 py-1.5 text-[light-dark(#1e40af,#9db4ff)] ring-1 ring-[#1e40af] hover:bg-[#1e40af] hover:text-white" type="button" onclick={() => ((changing = true), tick().then(() => document.getElementById('proxy-address')?.focus()))}>{t('proxies.address.change')}</button>
        </div>
        <p class="sr-only">{t(editing.proxy.has_user ? (editing.proxy.has_password ? 'proxies.address.saved.password' : 'proxies.address.saved.user') : 'proxies.address.saved')}</p>
      </div>
    {:else}
    <Field icon={ICONS.link} label={t('proxies.address')} for="proxy-address" quiet help={editing?.proxy ? t('proxies.address.replaces') : t('proxies.address.help')}>
      <input
        id="proxy-address"
        class="{field} font-mono text-sm placeholder:font-sans placeholder:text-[15px]"
        type="text"
        autocomplete="off"
        spellcheck="false"
        placeholder={t('proxies.address.placeholder')}
        required={!editing?.proxy}
        aria-describedby="proxy-address-help"
        bind:value={address}
      />
    </Field>
    {/if}
    {#if !editing?.proxy}
      <p class="mt-2 flex flex-wrap items-center gap-2 text-sm" aria-live="polite">
        <Button size="sm" disabled={typed === '' || (draft === 'checking' && draftFor === typed)} onclick={checkDraft}>{t('proxies.check.draft')}</Button>
        {#if draft && draftFor === typed}<ProxyCheck state={draft} checking={t('proxies.check.checking')} passed={(latency, exit) => (exit ? t('proxies.check.passed.exit', { exit, latency }) : t('proxies.check.passed', { latency }))} />{/if}
      </p>
    {/if}
    {#if editing?.proxy || checked}
      <!-- Any IANA name may be typed; the common ones are offered as it is. The admin checks it as it saves. -->
      <Field icon={ICONS.timezone} label={t('proxies.timezone')} for="proxy-timezone" quiet help={t('proxies.timezone.any')}>
        <input
          id="proxy-timezone"
          class={field}
          type="text"
          role="combobox"
          autocomplete="off"
          spellcheck="false"
          required
          aria-describedby="proxy-timezone-help"
          aria-autocomplete="list"
          aria-expanded={zoneOpen && zones.length > 0}
          aria-controls="proxy-timezone-offer"
          aria-activedescendant={zoneOpen && zones[zoneActive] ? `proxy-timezone-${zoneActive}` : undefined}
          bind:value={timezone}
          onfocus={() => ((zoneTyped = false), (zoneMoved = false), (zoneOpen = true), (zoneActive = 0))}
          onblur={() => (zoneOpen = false)}
          oninput={() => ((zoneTyped = true), (zoneOpen = true), (zoneActive = 0))}
          onkeydown={(e) => {
            const n = zones.length;
            if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && n) {
              e.preventDefault();
              zoneOpen = true;
              zoneMoved = true;
              zoneActive = (zoneActive + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
            } else if (e.key === 'Enter' && zoneOpen && (zoneTyped || zoneMoved) && zones[zoneActive]) {
              e.preventDefault();
              timezone = zones[zoneActive]!;
              zoneOpen = false;
            } else if (e.key === 'Escape' && zoneOpen) {
              // The list closes; the dialog around it stays.
              e.preventDefault();
              zoneOpen = false;
            }
          }}
        />
        {#if zoneOpen && zones.length}
          <!-- The common zones, as the languages' list under theirs: its name for people, the IANA name beside it. -->
          <ul
            id="proxy-timezone-offer"
            role="listbox"
            aria-label={t('proxies.timezone')}
            class="absolute inset-x-0 top-full z-20 mt-1.5 max-h-56 overflow-y-auto rounded-2xl bg-paper p-1 ring-1 ring-line [scrollbar-color:var(--color-line)_transparent] [scrollbar-width:thin] shadow-[0_18px_40px_-18px_rgb(0_0_0/0.6)]"
          >
            {#each zones as z, i (z)}
              <!-- Picked on the press, before the field's blur would close the list. -->
              <li
                id="proxy-timezone-{i}"
                role="option"
                aria-selected={z === timezone}
                class="flex cursor-pointer items-center justify-between gap-3 rounded-xl px-3 py-2 text-[15px] text-ink {i === zoneActive ? 'bg-accent-soft' : ''}"
                onmousedown={(e) => (e.preventDefault(), (timezone = z), (zoneOpen = false))}
                onmousemove={() => (zoneActive = i)}
              >
                <span class="truncate">{zoneName(z)}</span>
                <span class="shrink-0 font-mono text-[11px] uppercase tracking-[0.08em] text-muted">{z}</span>
              </li>
            {/each}
          </ul>
        {/if}
      </Field>
      <!-- The languages as a tag field: each one a tag in the field, first preferred, with its own ×; typed after them, a
           language by its name (the admin's offer, suggested as it is typed) or any tag, Enter or a comma adding it, and
           Backspace in an empty field taking the last one back (one always stays). -->
      <div class="mt-9">
        <div
          class="group relative flex flex-wrap items-center gap-1.5 rounded-3xl bg-field pb-2.5 pl-5 pr-2 pt-3.5 ring-1 ring-line transition hover:ring-ink/25 focus-within:ring-2 focus-within:ring-[#1e40af]"
        >
          <span class={floatLabel} id="proxy-languages-label">{t('proxies.languages')}</span>
          <Icon d={ICONS.languages} class="mr-1.5 size-4 shrink-0 text-muted transition-colors group-focus-within:text-[light-dark(#1e40af,#7c9cff)]" />
          <ul class="contents" aria-labelledby="proxy-languages-label">
            {#each languages as tag (tag)}
              <li class="flex items-center gap-1 rounded-full bg-[light-dark(#e8eeff,#18233f)] py-1 pl-3 pr-1 text-sm font-semibold text-[light-dark(#1e3a8a,#c9d6ff)] ring-1 ring-[light-dark(#c9d6fb,#2a3c6e)]">
                {languageName(tag, i18n.locale, options?.languages)}
                <button
                  class="grid size-5 place-items-center rounded-full text-muted transition hover:bg-[light-dark(#d6e0fd,#24335c)] hover:text-[light-dark(#1e3a8a,#fff)] disabled:opacity-40 {focusRing}"
                  type="button"
                  aria-label={t('proxies.languages.remove', { language: languageName(tag, i18n.locale, options?.languages) })}
                  disabled={languages.length === 1}
                  onclick={() => (languages = languages.filter((x) => x !== tag))}><Icon d="M7 7l10 10M17 7 7 17" class="size-3" /></button
                >
              </li>
            {/each}
          </ul>
          {#if languages.length < MAX_LANGUAGES}
            <input
              class="min-w-32 flex-1 bg-transparent px-2 py-1 text-[15px] text-ink outline-none placeholder:text-muted/60"
              type="text"
              role="combobox"
              autocomplete="off"
              spellcheck="false"
              placeholder={t('proxies.languages.add.prompt')}
              aria-label={t('proxies.languages.add')}
              aria-describedby="proxy-languages-other-help"
              aria-autocomplete="list"
              aria-expanded={suggesting}
              aria-controls="proxy-language-offer"
              aria-activedescendant={suggesting && suggestions[active] ? `proxy-language-${active}` : undefined}
              bind:value={otherLanguage}
              onfocus={() => ((suggesting = true), (active = 0))}
              onblur={() => (suggesting = false)}
              oninput={() => ((suggesting = true), (active = 0))}
              onkeydown={(e) => {
                const n = suggestions.length;
                if ((e.key === 'ArrowDown' || e.key === 'ArrowUp') && n) {
                  e.preventDefault();
                  suggesting = true;
                  active = (active + (e.key === 'ArrowDown' ? 1 : n - 1)) % n;
                } else if (e.key === 'Enter' || (e.key === ',' && otherLanguage.trim())) {
                  if (!otherLanguage.trim() && !(suggesting && n)) return;
                  e.preventDefault();
                  const chosen = suggesting ? suggestions[active] : undefined;
                  if (chosen) choose(chosen.tag);
                  else take();
                } else if (e.key === 'Escape' && suggesting) {
                  // The list closes; the dialog around it stays.
                  e.preventDefault();
                  e.stopPropagation();
                  suggesting = false;
                } else if (e.key === 'Backspace' && otherLanguage === '' && languages.length > 1) languages = languages.slice(0, -1);
              }}
            />
          {/if}
        </div>
        <div class="relative">
          {#if suggesting && suggestions.length}
            <ul
              id="proxy-language-offer"
              role="listbox"
              aria-label={t('proxies.languages.add')}
              class="absolute inset-x-0 top-0 z-20 mt-1.5 max-h-56 overflow-y-auto rounded-2xl bg-paper p-1 ring-1 ring-line [scrollbar-color:var(--color-line)_transparent] [scrollbar-width:thin] shadow-[0_18px_40px_-18px_rgb(0_0_0/0.6)]"
            >
              {#each suggestions as option, i (option.tag)}
                <!-- Picked on the press, before the field's blur would close the list. -->
                <li
                  id="proxy-language-{i}"
                  role="option"
                  aria-selected={i === active}
                  class="flex cursor-pointer items-center justify-between gap-3 rounded-xl px-3 py-2 text-[15px] {i === active ? 'bg-accent-soft text-ink' : 'text-ink'}"
                  onmousedown={(e) => (e.preventDefault(), choose(option.tag))}
                  onmousemove={() => (active = i)}
                >
                  <span class="truncate">{option.name}</span>
                  <span class="shrink-0 font-mono text-[11px] uppercase tracking-[0.08em] text-muted">{option.tag}</span>
                </li>
              {/each}
            </ul>
          {/if}
        </div>
        <!-- Its lines read to a screen reader alone, as the other fields' are: the field itself says enough on screen. -->
        <p class="sr-only">{t('proxies.languages.help')}</p>
        <p id="proxy-languages-other-help" class="sr-only">{t('proxies.languages.other.help', { max: MAX_LANGUAGES })}</p>
      </div>
    {/if}
    {#if dialogError}
      <p class="mt-5 flex items-start gap-2.5 rounded-2xl bg-bad/[0.07] px-4 py-3 text-sm font-semibold text-bad" role="alert">
        <Icon d={ICONS.warning} class="mt-px size-4 shrink-0" />{dialogError()}
      </p>
    {/if}
    <div class="mt-9 flex justify-end gap-3">
      <Button disabled={saving} icon={ICONS.back} onclick={close}>{t('proxies.cancel')}</Button>
      <Button variant="primary" type="submit" icon={saving ? undefined : editing?.proxy ? ICONS.check : ICONS.connect} disabled={!canSave}>
        {#if saving}
          <span class="size-4 animate-spin rounded-full border-2 border-white border-t-transparent" aria-hidden="true"></span>{editing?.proxy ? t('proxies.saving') : t('proxies.connecting')}
        {:else if editing?.proxy}
          {t('proxies.save')}
        {:else}
          {dialogError ? t('proxies.retry') : t('proxies.connect')}
        {/if}
      </Button>
    </div>
  </form>
</Dialog>
