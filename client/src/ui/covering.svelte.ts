// How many panels fill the screen's place now (a dialog or the replay player beside the sidebar, see Dialog.svelte and
// Replay.svelte): while any does, what it covers (a session's screen, its bar, its chat) is inert, so no focus and no
// keystroke reaches the live browser or the chat's terminal behind it. Each one counts itself in as it opens and out as
// it closes.

export const covering = $state({ count: 0 });

/** Counts a panel in; the function it returns counts it out, once. */
export function cover(): () => void {
  covering.count++;
  let done = false;
  return () => {
    if (done) return;
    done = true;
    covering.count--;
  };
}

/** The holds on each element made inert by a panel (see `holdInert`). */
const held = new Map<HTMLElement, number>();

/** Makes `element` inert until every hold on it is given back, once each, by the function returned. One already inert
 * by other means is left as it is: its own code gives it back. */
export function holdInert(element: HTMLElement): () => void {
  const holds = held.get(element);
  if (holds === undefined) {
    if (element.inert) return () => {};
    element.inert = true;
    held.set(element, 1);
  } else held.set(element, holds + 1);
  let done = false;
  return () => {
    if (done) return;
    done = true;
    const left = (held.get(element) ?? 1) - 1;
    if (left > 0) held.set(element, left);
    else {
      held.delete(element);
      element.inert = false;
    }
  };
}
