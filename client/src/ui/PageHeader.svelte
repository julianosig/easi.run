<script lang="ts">
  // A page's head, the same on every page, as an editorial page opens: its title large and in the accent, its icon before
  // it as tall as its letters, one plain line under it, and the design's divider below the whole; on the right, level with the title, the
  // page's add as the new design's blue pill, its words (`add.label`) after a "+".
  import Icon from './Icon.svelte';
  import { ICONS } from './icons.ts';
  import { pill, pillBlue } from './ui.ts';

  let {
    icon,
    title,
    subtitle,
    add,
  }: { icon: string; title: string; subtitle: string; add?: { label: string; onclick: () => void } | undefined } = $props();
</script>

<header class="flex flex-wrap items-end justify-between gap-x-6 gap-y-4">
  <div class="min-w-0">
    <h1 class="flex items-center gap-3 text-[2rem] font-semibold leading-tight tracking-[-0.03em] text-[light-dark(var(--color-accent),#7a9dff)]">
      <Icon d={icon} class="size-[0.9em] shrink-0" stroke={2.2} />{title}
    </h1>
    <p class="mt-1.5 text-sm leading-relaxed text-muted">{subtitle}</p>
  </div>
  {#if add}
    <button type="button" class="{pill} {pillBlue} shrink-0 pl-4 pr-5" onclick={add.onclick}><Icon d={ICONS.add} class="size-4" stroke={2.4} />{add.label}</button>
  {/if}
</header>
<!-- The design's own divider under it, as between the form's groups (app.css). -->
<div class="divider mt-6" aria-hidden="true"></div>
