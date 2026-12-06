// Whether the visitor paused the page's motion with its Pause button: the rows of cards and the headline's turns (which
// read it, and hear it as an event), the cards' drawings and every other CSS animation (app.css, through the page's
// data-paused), and the wandering cursor (Wander.svelte). One switch for the whole page.
export const pause = $state({ on: false });

export const isPaused = () => pause.on;

export function setPaused(on: boolean) {
  pause.on = on;
  document.documentElement.toggleAttribute('data-paused', on);
  dispatchEvent(new Event('easi-motion'));
}
