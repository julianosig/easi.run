<script lang="ts">
  // How to install it, under the promise: a small terminal with the one prompt to paste into a
  // coding agent on a server, or the shell command that fetches the installer to read before running it, chosen by its
  // tabs. Both are the docs' own (src/docs/pages/QuickStart.svelte); the prompt is in English, for the agent.
  import { NAME, ORIGIN } from './site.ts';
  import { focus } from './focus.ts';
  import { t } from '../i18n/index.ts';


  const ways = {
    prompt: { mark: '›', text: `Read ${ORIGIN}/install.md and install ${NAME} on this machine.` },
    curl: { mark: '$', text: `curl -fsSLO ${ORIGIN}/install.sh && less install.sh && bash install.sh` },
  } as const;
  type Way = keyof typeof ways;
  let way: Way = $state('prompt');
  let copied = $state(false);
  let reset: ReturnType<typeof setTimeout> | undefined;

  async function copy() {
    try {
      await navigator.clipboard.writeText(ways[way].text);
      copied = true;
      clearTimeout(reset);
      reset = setTimeout(() => (copied = false), 2000);
    } catch {
      // Selecting the text by hand still works.
    }
  }

  function choose(next: Way) {
    way = next;
    copied = false;
  }
</script>

<figure
  class="mx-auto mt-8 max-w-3xl overflow-hidden rounded-xl bg-term text-left shadow-[0_24px_60px_-30px_rgb(20_40_75/0.35)] ring-1 ring-line"
  aria-label={t('features.install.title')}
>
  <div class="flex items-center gap-3 border-b border-line bg-wash/60 py-2 pl-4 pr-2">
    <span class="flex gap-1.5" aria-hidden="true">
      <span class="size-2.5 rounded-full bg-line"></span><span class="size-2.5 rounded-full bg-line"></span><span
        class="size-2.5 rounded-full bg-line"
      ></span>
    </span>
    <div class="ml-2 flex gap-1" role="group">
      {#each ['prompt', 'curl'] as const as each (each)}
        <button
          type="button"
          class="flex items-center gap-1.5 rounded-md px-2 py-1 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] transition {way === each
            ? 'bg-surface text-ink shadow-sm ring-1 ring-line'
            : 'text-muted hover:text-ink'} {focus}"
          aria-pressed={way === each}
          onclick={() => choose(each)}
        >
          <!-- A speech bubble for the prompt to an agent, a shell's >_ for the command. -->
          <svg viewBox="0 0 16 16" class="size-3.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
            ><path d={each === 'prompt' ? 'M2.5 3.5h11v7h-6l-3 2.5v-2.5h-2z' : 'M2 3.5h12v9H2zM4.5 6.5l2 1.5-2 1.5M8 10h3'} /></svg
          >{each === 'prompt' ? t('page.install.prompt') : 'curl'}
        </button>
      {/each}
    </div>
    <!-- Where it installs: install.sh refuses anything but Linux on x86-64 (WSL 2 is Linux to it). -->
    <span class="ml-auto pr-2 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-muted max-sm:hidden">Linux / WSL · x86_64</span>
  </div>
  <div class="flex items-center gap-3 py-2 pl-4 pr-2">
    <span class="select-none font-mono text-[14px] text-accent" aria-hidden="true">{ways[way].mark}</span>
    <code class="min-w-0 flex-1 overflow-x-auto whitespace-nowrap py-1.5 font-mono text-[13.5px] text-ink [scrollbar-width:none] max-sm:whitespace-normal max-sm:[overflow-wrap:anywhere]">{ways[way].text}</code>
    <button
      class="flex shrink-0 items-center gap-1.5 rounded-lg bg-accent-strong px-3 py-2 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-white transition hover:bg-[light-dark(#1538b0,#2450c4)] {focus}"
      type="button"
      onclick={copy}
      aria-live="polite"
    >
      <!-- Two sheets to copy; a check once copied. -->
      <svg viewBox="0 0 16 16" class="size-3.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
        ><path d={copied ? 'M3 8.5l3 3 7-7' : 'M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3'} /></svg
      >{copied ? t('page.install.copied') : t('page.install.copy')}
    </button>
  </div>
</figure>
