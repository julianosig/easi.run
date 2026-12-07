<script lang="ts">
  // A form's field: the control with its icon inside, at its start, its name floating on its top edge on a ground of its
  // own, a word or two of placeholder in it, and under it one plain line on what to put there.
  import type { Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import { floatLabel } from './ui.ts';

  let {
    icon,
    label,
    for: id,
    help = '',
    quiet = false,
    children,
  }: { icon: string; label: string; for: string; help?: string; /** Its line read to a screen reader alone, not shown. */ quiet?: boolean; children: Snippet } = $props();
</script>

<div class="mt-9">
  <div class="group relative [&>input]:pl-12 [&>select]:pl-12">
    <label class={floatLabel} for={id}>{label}</label>
    <Icon d={icon} class="pointer-events-none absolute left-5 top-[calc(50%+2px)] size-4 -translate-y-1/2 text-muted transition group-focus-within:text-[light-dark(#1e40af,#7c9cff)]" />
    {@render children()}
  </div>
  {#if help}<p id="{id}-help" class={quiet ? 'sr-only' : 'mt-1.5 text-[13px] text-muted'}>{help}</p>{/if}
</div>
