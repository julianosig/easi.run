<script lang="ts">
  // The first page: the promise, the film of every feature, the prompt that installs it, and what I am built on.
  import { TECH } from '../lib/tech.ts';
  import Film from '../lib/Film.svelte';
  import { focus } from '../lib/focus.ts';
  import Install from '../lib/Install.svelte';
  import { t } from '../i18n/index.ts';

  const wrap = 'mx-auto max-w-[70rem] px-6';
</script>

<section id="demo" class="relative overflow-x-clip pb-12">
  <div class="hero-sky pointer-events-none absolute inset-x-0 -top-24 -z-10 h-[40rem]" aria-hidden="true"></div>
  <div class="pointer-events-none absolute left-1/2 top-[26rem] hero-glow -z-10 h-[44rem] w-[90rem] -translate-x-1/2" aria-hidden="true"></div>
  <div class="{wrap} pt-20 text-center">
    <h1 class="mx-auto max-w-4xl text-[clamp(2rem,3.6vw,3.25rem)] font-semibold leading-[1.08] tracking-[-0.03em]">
      {t('page.hero.title')} <span class="block text-accent">{t('page.hero.accent')}</span>
    </h1>
    <p class="mx-auto mt-5 max-w-5xl text-pretty text-lg leading-relaxed text-muted">{t('page.hero.lead')}</p>
  </div>

  <div class={wrap}>
    <Film />
    <Install />
  </div>

  <!-- What I am built on, under the film. -->
  <div class="{wrap} mt-14 text-center">
    <ul class="flex flex-wrap items-center justify-center gap-x-6 gap-y-3" aria-label={t('page.builtOn')}>
      {#each TECH as tech (tech.name)}
        <li class="flex items-center gap-2 text-sm text-muted">
          <svg viewBox="0 0 24 24" class="size-5 fill-current" aria-hidden="true"><path d={tech.d} /></svg>{tech.name}
        </li>
      {/each}
    </ul>
    <!-- Product Hunt's own badge, served from here: this site loads nothing from anyone else. -->
    <a
      class="mt-8 inline-block rounded-[10px] {focus}"
      href="https://www.producthunt.com/products/easi-run?utm_source=badge-follow&utm_medium=badge&utm_source=badge-easi-run"
      target="_blank"
      rel="noopener"
    >
      <img src="/product-hunt.svg" alt="easi.run on Product Hunt" width="250" height="54" loading="lazy" />
    </a>
  </div>
</section>
