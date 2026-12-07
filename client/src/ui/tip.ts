// An instant tooltip, for a button that is its icon alone: its name in a small dark label beside it, the moment the
// pointer is on it or the keyboard reaches it, and gone as either leaves (a browser's own `title` waits a second first).
// `{@attach tip(label)}` on the button; its accessible name stays its aria-label. The label is placed above the button,
// or below it when there is no room above, and kept inside the window.

import type { Attachment } from 'svelte/attachments';

export function tip(text: string): Attachment<HTMLElement> {
  return (element) => {
    let shown: HTMLDivElement | null = null;
    const show = () => {
      if (shown || !text) return;
      shown = document.createElement('div');
      shown.setAttribute('role', 'presentation');
      shown.textContent = text;
      shown.className =
        'pointer-events-none fixed z-[100] max-w-64 truncate rounded-md bg-ink px-2 py-1 text-[12px] font-semibold text-paper shadow-lg';
      document.body.append(shown);
      const box = element.getBoundingClientRect();
      const own = shown.getBoundingClientRect();
      const above = box.top - own.height - 6;
      const top = above >= 4 ? above : box.bottom + 6;
      const left = Math.min(Math.max(4, box.left + box.width / 2 - own.width / 2), innerWidth - own.width - 4);
      shown.style.top = `${top}px`;
      shown.style.left = `${left}px`;
    };
    const hide = () => {
      shown?.remove();
      shown = null;
    };
    // Keyboard focus on it or on what it holds (a label's select), not a click's.
    const focused = () => (element.matches(':focus-visible') || element.querySelector(':focus-visible')) && show();
    element.addEventListener('pointerenter', show);
    element.addEventListener('pointerleave', hide);
    element.addEventListener('focusin', focused);
    element.addEventListener('focusout', hide);
    element.addEventListener('click', hide);
    return () => {
      hide();
      element.removeEventListener('pointerenter', show);
      element.removeEventListener('pointerleave', hide);
      element.removeEventListener('focusin', focused);
      element.removeEventListener('focusout', hide);
      element.removeEventListener('click', hide);
    };
  };
}
