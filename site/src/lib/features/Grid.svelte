<script lang="ts">
  // Every feature on the first page, each a card with its own drawing, each group an endless carousel across the whole
  // width of the window that follows a sideways scroll, a drag, a swipe or the arrow keys once it has focus (marquee.ts),
  // close under the one before. A group's name is for screen readers alone, and names its row; the group is anchored
  // (features-<group>). The row's second copy, which only closes the loop, is added in the browser: the page's HTML
  // carries each card once.
  import { onMount } from 'svelte';
  import { GROUPS } from './index.ts';
  import { playing } from './playing.ts';
  import { marquee } from './marquee.ts';
  import { isPaused, setPaused } from '../pause.svelte.ts';
  import { say, t } from '../../i18n/index.ts';

  let looped = $state(false);
  let paused = $state(isPaused());
  function toggle() {
    paused = !paused;
    setPaused(paused);
  }
  onMount(() => (looped = true));
</script>

<!-- One switch to stop everything that moves on its own on the page, and start it again: before the rows, so the
     keyboard reaches it first, and only with the script that does it. -->
{#if looped}
  <div class="mb-3 flex justify-end">
    <button
      type="button"
      class="flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 font-mono text-[10.5px] font-semibold uppercase tracking-[0.12em] text-muted transition hover:bg-wash hover:text-ink focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent"
      onclick={toggle}
    >
      <svg viewBox="0 0 16 16" class="size-3.5" fill="currentColor" aria-hidden="true"
        ><path d={paused ? 'M4.5 3v10l8.5-5z' : 'M4.5 3h2.5v10H4.5zM9 3h2.5v10H9z'} /></svg
      >{paused ? t('page.motion.play') : t('page.motion.pause')}
    </button>
  </div>
{/if}

{#each GROUPS as group, g (group.id)}
  <section id="features-{group.id}" class="{g ? 'mt-4' : ''} scroll-mt-24" aria-labelledby="features-{group.id}-name">
    <h2 id="features-{group.id}-name" class="sr-only">{say(`features.group.${group.id}`)}</h2>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex: the row takes focus so the arrow keys can move it. -->
    <div
      tabindex="0"
      role="region"
      aria-labelledby="features-{group.id}-name"
      class="mx-[calc(50%-50vw)] cursor-grab select-none overflow-x-auto [scrollbar-width:none] focus-visible:outline-2 focus-visible:-outline-offset-2 focus-visible:outline-accent [mask-image:linear-gradient(90deg,transparent,#000_5%,#000_95%,transparent)] active:cursor-grabbing"
    >
      <div class="flex w-max will-change-transform" {@attach marquee({ reverse: g % 2 === 1 })}>
        {#each looped ? [0, 1] : [0] as copy (copy)}
          <ul class="flex gap-4 pr-4" aria-hidden={copy ? 'true' : undefined} inert={copy === 1}>
            {#each group.cards as { id, art: Art } (id)}
              <li class="w-[19rem] shrink-0 rounded-2xl bg-wash p-6 sm:w-[21rem]" data-off {@attach playing}>
                <Art />
                <h3 class="mt-5 text-lg font-semibold tracking-tight">{say(`features.${id}.title`)}</h3>
                <p class="mt-2 text-[15px] leading-relaxed text-muted">{say(`features.${id}.text`)}</p>
              </li>
            {/each}
          </ul>
        {/each}
      </div>
    </div>
  </section>
{/each}

