<script lang="ts">
  // A code block with a copy button, highlighted in its language (`lang`, also its label) when the docs read it.
  import { focus } from '../lib/focus.ts';
  import { highlight } from './highlight.ts';
  import { t } from './i18n.ts';
  let { code, lang = '' }: { code: string; lang?: string } = $props();
  const html = $derived(highlight(code, lang));
  let copied = $state(false);
  let reset: ReturnType<typeof setTimeout> | undefined;

  async function copy() {
    try {
      await navigator.clipboard.writeText(code);
      copied = true;
      // Each copy shows "Copied" for the full two seconds, however soon after the last one it comes.
      clearTimeout(reset);
      reset = setTimeout(() => (copied = false), 2000);
    } catch {
      // Selecting the text by hand still works.
    }
  }
</script>

<!-- The same terminal as the first page's install box: white in light, near-black in dark. -->
<div class="group relative mt-5 overflow-hidden rounded-xl bg-term text-[13.5px] leading-6 text-ink ring-1 ring-line">
  <div class="flex items-center justify-between border-b border-line bg-wash/60 py-1.5 pl-4 pr-1.5">
    <span class="font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-muted">{lang}</span>
    <button
      class="flex items-center gap-1.5 rounded-lg bg-accent-strong px-2.5 py-1.5 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-white transition hover:bg-[light-dark(#1538b0,#2450c4)] {focus}"
      type="button"
      onclick={copy}
    >
      <!-- Two sheets to copy; a check once copied. -->
      <svg viewBox="0 0 16 16" class="size-3.5" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"
        ><path d={copied ? 'M3 8.5l3 3 7-7' : 'M5.5 5.5h8v8h-8zM10.5 5.5v-3h-8v8h3'} /></svg
      >{copied ? t('shell.copied') : t('shell.copy')}
    </button>
  </div>
  <!-- highlight.js escapes the code: only its own spans are markup. -->
  <pre class="code overflow-x-auto px-4 py-3.5 font-mono"><code>{#if html !== null}{@html html}{:else}{code}{/if}</code></pre>
</div>

<style>
  /* Tokens in the brand's blue and coral: deep enough to read on the light ground, lightened on the dark one. */
  .code :global(.hljs-comment),
  .code :global(.hljs-meta) {
    color: var(--color-muted);
  }
  .code :global(.hljs-keyword),
  .code :global(.hljs-built_in),
  .code :global(.hljs-literal),
  .code :global(.hljs-selector-tag),
  .code :global(.hljs-name) {
    color: light-dark(#2457f5, #8fb0ff);
  }
  .code :global(.hljs-string),
  .code :global(.hljs-regexp) {
    color: light-dark(#15803d, #9be3b4);
  }
  .code :global(.hljs-attr),
  .code :global(.hljs-attribute),
  .code :global(.hljs-section),
  .code :global(.hljs-title) {
    color: light-dark(#c2410c, #ffb199);
  }
  .code :global(.hljs-number),
  .code :global(.hljs-variable),
  .code :global(.hljs-template-variable),
  .code :global(.hljs-params) {
    color: light-dark(#a16207, #f7d58b);
  }
</style>
