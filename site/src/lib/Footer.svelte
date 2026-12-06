<script lang="ts">
  // The site's footer, on every page: the product's pages, the developers' way in (the docs and the repository), the
  // project (its license, security model and Product Hunt page), and every language, each named in itself.
  import { DEMO, PAGES, REPO, type Page } from './site.ts';
  import { focus } from './focus.ts';
  import { AUTONYMS, LOCALES, locale, pathOf, t } from '../i18n/index.ts';

  let { page }: { page: Page } = $props();

  const docs = (part = '') => `https://docs.easi.run${pathOf(locale())}${part}`;
  const columns = [
    {
      title: t('page.footer.product'),
      links: [
        { label: t('page.nav.demo'), href: `${DEMO.url}?locale=${locale()}` },
        { label: t('page.nav.features'), href: `${pathOf(locale())}#features` },
        { label: t('page.nav.compare'), href: pathOf(locale(), PAGES.compare) },
      ],
    },
    {
      title: t('page.footer.developers'),
      links: [
        { label: t('page.nav.docs'), href: docs() },
        { label: t('page.install.guide'), href: docs('#/quick-start') },
        { label: t('page.footer.agents'), href: docs('#/agents') },
        { label: t('page.footer.api'), href: docs('#/api') },
        { label: 'GitHub', href: REPO },
      ],
    },
    {
      title: t('page.footer.project'),
      links: [
        { label: t('page.footer.license'), href: `${REPO}/blob/main/LICENSE` },
        { label: t('page.footer.security'), href: docs('#/security') },
        { label: 'Product Hunt', href: 'https://www.producthunt.com/products/easi-run' },
      ],
    },
  ];
  const link = `rounded text-[14px] text-muted transition hover:text-ink ${focus}`;
  const heading = 'font-mono text-[11px] font-semibold uppercase tracking-[0.14em] text-muted/80';
</script>

<footer>
  <div class="divider" aria-hidden="true"></div>
  <nav class="mx-auto grid max-w-[66rem] grid-cols-2 gap-8 px-6 py-14 sm:grid-cols-[1fr_1fr_1fr_1.5fr]" aria-label={t('page.footer.label')}>
    {#each columns as column (column.title)}
      <div>
        <h2 class={heading}>{column.title}</h2>
        <ul class="mt-4 space-y-2.5">
          {#each column.links as item (item.href)}
            <li><a href={item.href} class={link}>{item.label}</a></li>
          {/each}
        </ul>
      </div>
    {/each}
    <div class="max-sm:col-span-2">
      <h2 class={heading}>{t('page.nav.language')}</h2>
      <ul class="mt-4 grid grid-cols-2 gap-x-4 gap-y-2.5">
        {#each LOCALES as each (each)}
          <li>
            <a
              href={pathOf(each, PAGES[page])}
              lang={each}
              hreflang={each}
              class="{link} {each === locale() ? 'font-semibold text-ink' : ''}"
              aria-current={each === locale() ? 'page' : undefined}>{AUTONYMS[each]}</a
            >
          </li>
        {/each}
      </ul>
    </div>
  </nav>
  <div class="mx-auto flex max-w-[66rem] flex-wrap items-center justify-between gap-4 border-t px-6 py-6 [border-image:linear-gradient(90deg,transparent,var(--color-line),transparent)_1]">
    <p class="font-mono text-[12px] text-muted">© 2026 easi.run · AGPL-3.0</p>
    <a
      class="inline-block rounded-[10px] {focus}"
      href="https://www.producthunt.com/products/easi-run?utm_source=badge-follow&utm_medium=badge&utm_source=badge-easi-run"
      target="_blank"
      rel="noopener"
    >
      <img src="/product-hunt.svg" alt="easi.run on Product Hunt" width="200" height="43" loading="lazy" />
    </a>
  </div>
</footer>
