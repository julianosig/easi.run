<script lang="ts">
  // The first page: the promise with its badges, what it comes with, the install terminal, what it is built on and the
  // least it installs on, then every feature, each group an endless carousel.
  import { TECH } from '../lib/tech.ts';
  import Install from '../lib/Install.svelte';
  import Grid from '../lib/features/Grid.svelte';
  import { onMount } from 'svelte';
  import { fly } from 'svelte/transition';
  import { reducedMotion } from '../lib/motion.ts';
  import { isPaused } from '../lib/pause.svelte.ts';
  import { locale, t } from '../i18n/index.ts';

  // The agents that open beside the page, named in turn in the headline: every few seconds the next, standing still
  // when the visitor asks for less motion. The accent's words around the name, in this language's order.
  // Each with its mark: Claude Code's, Codex's and Muse Code's (Meta's) as the app shows them
  // (client/src/ui/ProductLogo.svelte: Simple Icons, CC0), Antigravity's from LobeHub's icons (MIT).
  const MARKS = [
    { name: 'Claude Code', color: 'text-[#d97757]', d: 'm4.7144 15.9555 4.7174-2.6471.079-.2307-.079-.1275h-.2307l-.7893-.0486-2.6956-.0729-2.3375-.0971-2.2646-.1214-.5707-.1215-.5343-.7042.0546-.3522.4797-.3218.686.0608 1.5179.1032 2.2767.1578 1.6514.0972 2.4468.255h.3886l.0546-.1579-.1336-.0971-.1032-.0972L6.973 9.8356l-2.55-1.6879-1.3356-.9714-.7225-.4918-.3643-.4614-.1578-1.0078.6557-.7225.8803.0607.2246.0607.8925.686 1.9064 1.4754 2.4893 1.8336.3643.3035.1457-.1032.0182-.0728-.164-.2733-1.3539-2.4467-1.445-2.4893-.6435-1.032-.17-.6194c-.0607-.255-.1032-.4674-.1032-.7285L6.287.1335 6.6997 0l.9957.1336.419.3642.6192 1.4147 1.0018 2.2282 1.5543 3.0296.4553.8985.2429.8318.091.255h.1579v-.1457l.1275-1.706.2368-2.0947.2307-2.6957.0789-.7589.3764-.9107.7468-.4918.5828.2793.4797.686-.0668.4433-.2853 1.8517-.5586 2.9021-.3643 1.9429h.2125l.2429-.2429.9835-1.3053 1.6514-2.0643.7286-.8196.85-.9046.5464-.4311h1.0321l.759 1.1293-.34 1.1657-1.0625 1.3478-.8804 1.1414-1.2628 1.7-.7893 1.36.0729.1093.1882-.0183 2.8535-.607 1.5421-.2794 1.8396-.3157.8318.3886.091.3946-.3278.8075-1.967.4857-2.3072.4614-3.4364.8136-.0425.0304.0486.0607 1.5482.1457.6618.0364h1.621l3.0175.2247.7892.522.4736.6376-.079.4857-1.2142.6193-1.6393-.3886-3.825-.9107-1.3113-.3279h-.1822v.1093l1.0929 1.0686 2.0035 1.8092 2.5075 2.3314.1275.5768-.3218.4554-.34-.0486-2.2039-1.6575-.85-.7468-1.9246-1.621h-.1275v.17l.4432.6496 2.3436 3.5214.1214 1.0807-.17.3521-.6071.2125-.6679-.1214-1.3721-1.9246L14.38 17.959l-1.1414-1.9428-.1397.079-.674 7.2552-.3156.3703-.7286.2793-.6071-.4614-.3218-.7468.3218-1.4753.3886-1.9246.3157-1.53.2853-1.9004.17-.6314-.0121-.0425-.1397.0182-1.4328 1.9672-2.1796 2.9446-1.7243 1.8456-.4128.164-.7164-.3704.0667-.6618.4008-.5889 2.386-3.0357 1.4389-1.882.929-1.0868-.0062-.1579h-.0546l-6.3385 4.1164-1.1293.1457-.4857-.4554.0608-.7467.2307-.2429 1.9064-1.3114Z' },
    { name: 'Codex', color: 'text-ink', d: 'M22.2819 9.8211a5.9847 5.9847 0 0 0-.5157-4.9108 6.0462 6.0462 0 0 0-6.5098-2.9A6.0651 6.0651 0 0 0 4.9807 4.1818a5.9847 5.9847 0 0 0-3.9977 2.9 6.0462 6.0462 0 0 0 .7427 7.0966 5.98 5.98 0 0 0 .511 4.9107 6.051 6.051 0 0 0 6.5146 2.9001A5.9847 5.9847 0 0 0 13.2599 24a6.0557 6.0557 0 0 0 5.7718-4.2058 5.9894 5.9894 0 0 0 3.9977-2.9001 6.0557 6.0557 0 0 0-.7475-7.0729zm-9.022 12.6081a4.4755 4.4755 0 0 1-2.8764-1.0408l.1419-.0804 4.7783-2.7582a.7948.7948 0 0 0 .3927-.6813v-6.7369l2.02 1.1686a.071.071 0 0 1 .038.052v5.5826a4.504 4.504 0 0 1-4.4945 4.4944zm-9.6607-4.1254a4.4708 4.4708 0 0 1-.5346-3.0137l.142.0852 4.783 2.7582a.7712.7712 0 0 0 .7806 0l5.8428-3.3685v2.3324a.0804.0804 0 0 1-.0332.0615L9.74 19.9502a4.4992 4.4992 0 0 1-6.1408-1.6464zM2.3408 7.8956a4.485 4.485 0 0 1 2.3655-1.9728V11.6a.7664.7664 0 0 0 .3879.6765l5.8144 3.3543-2.0201 1.1685a.0757.0757 0 0 1-.071 0l-4.8303-2.7865A4.504 4.504 0 0 1 2.3408 7.872zm16.5963 3.8558L13.1038 8.364 15.1192 7.2a.0757.0757 0 0 1 .071 0l4.8303 2.7913a4.4944 4.4944 0 0 1-.6765 8.1042v-5.6772a.79.79 0 0 0-.407-.667zm2.0107-3.0231l-.142-.0852-4.7735-2.7818a.7759.7759 0 0 0-.7854 0L9.409 9.2297V6.8974a.0662.0662 0 0 1 .0284-.0615l4.8303-2.7866a4.4992 4.4992 0 0 1 6.6802 4.66zM8.3065 12.863l-2.02-1.1638a.0804.0804 0 0 1-.038-.0567V6.0742a4.4992 4.4992 0 0 1 7.3757-3.4537l-.142.0805L8.704 5.459a.7948.7948 0 0 0-.3927.6813zm1.0976-2.3654l2.602-1.4998 2.6069 1.4998v2.9994l-2.5974 1.4997-2.6067-1.4997Z' },
    { name: 'Antigravity', color: 'text-ink', d: 'M21.751 22.607c1.34 1.005 3.35.335 1.508-1.508C17.73 15.74 18.904 1 12.037 1 5.17 1 6.342 15.74.815 21.1c-2.01 2.009.167 2.511 1.507 1.506 5.192-3.517 4.857-9.714 9.715-9.714 4.857 0 4.522 6.197 9.714 9.715z' },
    { name: 'Muse Code', color: 'text-[#0467df]', d: 'M6.915 4.03c-1.968 0-3.683 1.28-4.871 3.113C.704 9.208 0 11.883 0 14.449c0 .706.07 1.369.21 1.973a6.624 6.624 0 0 0 .265.86 5.297 5.297 0 0 0 .371.761c.696 1.159 1.818 1.927 3.593 1.927 1.497 0 2.633-.671 3.965-2.444.76-1.012 1.144-1.626 2.663-4.32l.756-1.339.186-.325c.061.1.121.196.183.3l2.152 3.595c.724 1.21 1.665 2.556 2.47 3.314 1.046.987 1.992 1.22 3.06 1.22 1.075 0 1.876-.355 2.455-.843a3.743 3.743 0 0 0 .81-.973c.542-.939.861-2.127.861-3.745 0-2.72-.681-5.357-2.084-7.45-1.282-1.912-2.957-2.93-4.716-2.93-1.047 0-2.088.467-3.053 1.308-.652.57-1.257 1.29-1.82 2.05-.69-.875-1.335-1.547-1.958-2.056-1.182-.966-2.315-1.303-3.454-1.303zm10.16 2.053c1.147 0 2.188.758 2.992 1.999 1.132 1.748 1.647 4.195 1.647 6.4 0 1.548-.368 2.9-1.839 2.9-.58 0-1.027-.23-1.664-1.004-.496-.601-1.343-1.878-2.832-4.358l-.617-1.028a44.908 44.908 0 0 0-1.255-1.98c.07-.109.141-.224.211-.327 1.12-1.667 2.118-2.602 3.358-2.602zm-10.201.553c1.265 0 2.058.791 2.675 1.446.307.327.737.871 1.234 1.579l-1.02 1.566c-.757 1.163-1.882 3.017-2.837 4.338-1.191 1.649-1.81 1.817-2.486 1.817-.524 0-1.038-.237-1.383-.794-.263-.426-.464-1.13-.464-2.046 0-2.221.63-4.535 1.66-6.088.454-.687.964-1.226 1.533-1.533a2.264 2.264 0 0 1 1.088-.285z' },
  ];
  const AGENTS = MARKS.map((mark) => mark.name);
  const accent = t('page.hero.accent', { agent: '\u0000' }).split('\u0000');
  /** Every agent, as this language lists them ("Claude Code, Codex, Antigravity & Muse Code"). */
  const listed = new Intl.ListFormat(locale(), { type: 'conjunction' }).format(AGENTS);
  /** Turns of the name: twice round, then it rests on the first, so nothing moves on for good. */
  const TURNS = AGENTS.length * 2;
  let agent = $state(0);
  onMount(() => {
    let turns = 0;
    const turn = setInterval(() => {
      if (reducedMotion.current || isPaused()) return;
      agent = (agent + 1) % AGENTS.length;
      if (++turns === TURNS) clearInterval(turn);
    }, 2600);
    return () => clearInterval(turn);
  });

  const wrap = 'mx-auto max-w-[66rem] px-6';
  // The minimum to install on, each with its mark: a chip, a memory stick, a disk, Docker's whale, a cog for systemd.
  // The cores are not checked by install.sh: they are what one browser may use (CONTROLLER_BROWSER_CPUS, 2 by default).
  const needs: { key: 'cpu' | 'ram' | 'disk' | 'docker' | 'systemd'; icon?: string; fill?: string }[] = [
    { key: 'cpu', icon: 'M4 4h8v8H4zM6.5 6.5h3v3h-3zM6 1.5V4M10 1.5V4M6 12v2.5M10 12v2.5M1.5 6H4M1.5 10H4M12 6h2.5M12 10h2.5' },
    { key: 'ram', icon: 'M2 5h12v6H2zM4.5 7.5v1M7 7.5v1M9.5 7.5v1M12 7.5v1M4 11v2M8 11v2M12 11v2' },
    { key: 'disk', icon: 'M2.5 4h11v8h-11zM2.5 9h11M11 10.5h.5' },
    { key: 'docker', fill: TECH.find((tech) => tech.name === 'Docker')!.d },
    { key: 'systemd', icon: 'M8 5.5a2.5 2.5 0 1 1 0 5 2.5 2.5 0 0 1 0-5zM8 1.5v2M8 12.5v2M1.5 8h2M12.5 8h2M3.4 3.4l1.4 1.4M11.2 11.2l1.4 1.4M3.4 12.6l1.4-1.4M11.2 4.8l1.4-1.4' },
  ];
  const badges = [
    { key: 'badge.open', square: 'bg-accent' },
    { key: 'badge.self', square: 'bg-[#40a0c8]' },
    // The saved sessions' vaults: XChaCha20-Poly1305 with 256-bit keys and Argon2id, symmetric only, which a quantum
    // computer does not break (admin/src/keys.rs). The live connection is not claimed.
    { key: 'badge.quantum', square: 'bg-you' },
  ] as const;
</script>

<section id="install" class="relative scroll-mt-24 overflow-x-clip pb-12">
  <div class="hero-sky pointer-events-none absolute inset-x-0 -top-24 -z-10 h-[40rem]" aria-hidden="true"></div>
  <div class="pointer-events-none absolute left-1/2 top-[26rem] hero-glow -z-10 h-[44rem] w-[90rem] -translate-x-1/2" aria-hidden="true"></div>
  <div class="{wrap} pt-20 text-center">
    <h1 class="mx-auto max-w-5xl text-[clamp(2rem,4.4vw,3.75rem)] font-semibold leading-[1.04] tracking-[-0.035em]">
      <!-- Read whole, with every agent named; shown with one agent at a time, its name the line's last words, sliding in as
           it changes; on a phone the line keeps room for two, so the page below never moves as a longer name wraps. -->
      <span class="sr-only">{t('page.hero.title')} {t('page.hero.accent', { agent: listed })}</span>
      <span aria-hidden="true">
        {t('page.hero.title')}
        <span class="block max-sm:min-h-[2.08em]"
          >{accent[0]}{#key agent}<span class="inline-flex items-center gap-[0.22em] whitespace-nowrap align-bottom" in:fly={{ y: 18, duration: 420 }}
            ><svg viewBox="0 0 24 24" class="size-[0.82em] shrink-0 fill-current {MARKS[agent].color}"><path d={MARKS[agent].d} /></svg
            ><span class="relative isolate"
              >{AGENTS[agent]}<!-- A thin solid blue marker under the name, below its letters, swept in as the name
                comes in. --><span
                class="marker absolute inset-x-[-0.02em] -bottom-[0.14em] -z-10 h-[0.13em] rounded-full bg-accent"
              ></span
              ></span
            ></span
          >{/key}{accent[1]}</span
        >
      </span>
    </h1>
    <ul class="mt-6 flex flex-wrap items-center justify-center gap-x-5 gap-y-2 text-[17px] text-muted">
      {#each badges as badge, i (badge.key)}
        {#if i}<li class="h-4 w-px bg-line max-sm:hidden" aria-hidden="true"></li>{/if}
        <li class="flex items-center gap-2">
          <span class="size-2.5 rounded-[2px] {badge.square}" aria-hidden="true"></span><strong class="font-semibold text-ink">{t(`page.${badge.key}`)}</strong>
          {t(`page.${badge.key}.text`)}
        </li>
      {/each}
    </ul>
    <!-- What it comes with, in one sentence, as in a launch post. -->
    <p class="mx-auto mt-6 max-w-3xl text-pretty text-lg leading-relaxed text-muted">{t('page.hero.lead')}</p>
    <Install />
    <!-- What I am built on, under the install terminal: the marks alone, in one row, each named on hover and to
         screen readers. -->
    <ul class="mx-auto mt-8 flex max-w-3xl flex-wrap items-center justify-center gap-x-5 gap-y-3" aria-label={t('page.builtOn')}>
      {#each TECH as tech (tech.name)}
        <li class="text-muted" title={tech.name}>
          <svg viewBox="0 0 24 24" class="size-6 fill-current" aria-hidden="true"><path d={tech.d} /></svg><span class="sr-only">{tech.name}</span>
        </li>
      {/each}
    </ul>
    <!-- Under the marks, what install.sh refuses to run without (preflight_host, docker_endpoint), each with its own
         mark: cores, memory, disk, Docker, systemd. -->
    <ul class="mx-auto mt-5 flex max-w-3xl flex-wrap items-center justify-center gap-x-4 gap-y-1.5 font-mono text-[11px] font-semibold uppercase tracking-[0.12em] text-muted">
      <li class="text-ink/70">{t('page.install.minimum')}</li>
      {#each needs as need (need.key)}
        <li class="flex items-center gap-1.5">
          {#if need.fill}
            <svg viewBox="0 0 24 24" class="size-3.5 fill-current" aria-hidden="true"><path d={need.fill} /></svg>
          {:else}
            <svg viewBox="0 0 16 16" class="size-3.5" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
              ><path d={need.icon} /></svg
            >
          {/if}{t(`page.install.req.${need.key}`)}
        </li>
      {/each}
    </ul>
  </div>
</section>

<!-- Every feature. -->
<section id="features" class="scroll-mt-24 pb-24">
  <div class="mx-auto max-w-[70rem] px-6">
    <Grid />
  </div>
</section>
