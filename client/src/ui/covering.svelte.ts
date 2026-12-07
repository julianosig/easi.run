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
