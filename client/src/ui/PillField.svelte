<script lang="ts">
  // The new design's one-line field: a pill of the buttons' shape, its icon inside, lit as it is typed in, with the
  // focus in it as it appears, named to a screen reader alone (`label`: the dialog's words say what goes there). While
  // it is empty its examples are typed out and erased in turn, what kind of thing goes there at a glance; still, the
  // first one whole, for whoever asks for less motion.
  import type { HTMLInputAttributes } from 'svelte/elements';
  import Icon from './Icon.svelte';

  let {
    icon,
    label,
    examples,
    value = $bindable(''),
    ref = $bindable(),
    ...rest
  }: {
    icon: string;
    label: string;
    examples: readonly string[];
    value?: string;
    ref?: HTMLInputElement | undefined;
  } & Omit<HTMLInputAttributes, 'value' | 'placeholder' | 'class'> = $props();

  let hint = $state('');
  $effect(() => {
    const words = examples.filter(Boolean);
    hint = words[0] ?? '';
    if (value || words.length === 0 || matchMedia('(prefers-reduced-motion: reduce)').matches) return;
    let which = 0;
    let shown = 0;
    let erasing = false;
    let wait = 0;
    const timer = setInterval(() => {
      const word = words[which]!;
      if (wait > 0) {
        wait--;
        return;
      }
      if (!erasing) {
        shown++;
        if (shown >= word.length) {
          erasing = true;
          wait = 18;
        }
      } else {
        shown--;
        if (shown <= 0) {
          erasing = false;
          which = (which + 1) % words.length;
          wait = 4;
        }
      }
      hint = words[which]!.slice(0, shown) || ' ';
    }, 70);
    return () => clearInterval(timer);
  });
</script>

<div class="group relative">
  <Icon d={icon} class="pointer-events-none absolute left-5 top-1/2 size-4 -translate-y-1/2 text-muted transition-colors group-focus-within:text-[light-dark(#1e40af,#7c9cff)]" />
  <input
    class="h-12 w-full rounded-full bg-field pl-12 pr-5 text-[15px] text-ink outline-none ring-1 ring-line transition placeholder:text-muted/60 hover:ring-ink/25 focus:ring-2 focus:ring-[#1e40af]"
    placeholder={hint}
    aria-label={label}
    bind:this={ref}
    bind:value
    {@attach (input) => input.focus()}
    {...rest}
  />
</div>
