// An endless row of cards that slides on its own and follows the hand: a sideways scroll (a trackpad's swipe, or the
// wheel with Shift held), a drag with the mouse or a swipe of the finger, or the arrow keys once the row has focus,
// move it, and it carries on sliding from where it was left. The row holds its cards twice over, so moving by half its
// width shows the same picture again and the loop has no seam. It stands still under the pointer or with the keyboard
// on it, while it is off the screen (nothing is drawn then), when the visitor pauses the page's motion (pause.svelte.ts), and
// on its own when the system asks for less motion; the hand still moves it. A vertical scroll is never taken: the page scrolls as usual.
import type { Attachment } from 'svelte/attachments';
import { isPaused } from '../pause.svelte.ts';

/** How far an arrow key moves the row: about one card. */
const STEP = 352;

export function marquee({ speed = 50, reverse = false }: { speed?: number; reverse?: boolean } = {}): Attachment<HTMLElement> {
  return (track) => {
    const viewport = track.parentElement!;
    // The row scrolls natively until this runs (without JavaScript, every card stays reachable); from here, it moves it.
    viewport.style.overflow = 'hidden';
    // Horizontal swipes are its own from here; without it, the native scroll takes them.
    viewport.style.touchAction = 'pan-y pinch-zoom';
    const still = matchMedia('(prefers-reduced-motion: reduce)');
    let x = 0;
    let half = 0;
    let last = 0;
    let frame = 0;
    let hovered = false;
    let focused = false;
    let shown = false;
    let drag: { id: number; from: number; at: number; moved: boolean } | undefined;

    const paint = () => {
      if (half) x = ((x % half) + half) % half;
      track.style.transform = `translate3d(${-x}px, 0, 0)`;
    };
    const sliding = () => shown && !hovered && !focused && !drag && !still.matches && !isPaused();
    const tick = (now: number) => {
      if (!sliding()) {
        frame = 0;
        last = 0;
        return;
      }
      const step = last ? Math.min(now - last, 64) : 0;
      last = now;
      x += ((reverse ? -1 : 1) * speed * step) / 1000;
      paint();
      frame = requestAnimationFrame(tick);
    };
    /** Slides again if it should and is not already. */
    const wake = () => {
      if (!frame && sliding()) frame = requestAnimationFrame(tick);
    };

    const measure = () => {
      half = track.scrollWidth / 2;
      paint();
    };
    const sizes = new ResizeObserver(measure);
    sizes.observe(track);
    measure();
    const seen = new IntersectionObserver(([entry]) => {
      shown = entry!.isIntersecting;
      wake();
    });
    seen.observe(viewport);

    // Sideways only: a mostly vertical wheel is left to the page.
    const wheel = (event: WheelEvent) => {
      const sideways = Math.abs(event.deltaX) > Math.abs(event.deltaY) ? event.deltaX : event.shiftKey ? event.deltaY : 0;
      if (!sideways) return;
      event.preventDefault();
      x += sideways;
      paint();
    };
    const key = (event: KeyboardEvent) => {
      const by = event.key === 'ArrowRight' ? STEP : event.key === 'ArrowLeft' ? -STEP : 0;
      if (!by) return;
      event.preventDefault();
      // The keyboard is in use on this row: it holds it still, as its focus would have from the start.
      focused = true;
      x += by;
      paint();
    };
    // The release is heard wherever it happens, so a press let go outside the row never leaves it dragging.
    const end = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.id) return;
      drag = undefined;
      removeEventListener('pointerup', end);
      removeEventListener('pointercancel', end);
      wake();
    };
    const down = (event: PointerEvent) => {
      if (event.pointerType === 'mouse' && event.button !== 0) return;
      drag = { id: event.pointerId, from: event.clientX, at: x, moved: false };
      addEventListener('pointerup', end);
      addEventListener('pointercancel', end);
    };
    const move = (event: PointerEvent) => {
      if (!drag || event.pointerId !== drag.id) return;
      const by = event.clientX - drag.from;
      if (!drag.moved && Math.abs(by) > 4) {
        drag.moved = true;
        viewport.setPointerCapture(event.pointerId);
      }
      if (drag.moved) {
        x = drag.at - by;
        paint();
      }
    };
    // The pointer and the keyboard each hold it still on their own: one leaving does not release the other.
    const over = () => (hovered = true);
    const out = () => {
      hovered = false;
      wake();
    };
    // Only the keyboard's focus holds it: a click focuses the row too, and the pointer leaving must still release it.
    const enter = () => (focused = viewport.matches(':focus-visible'));
    const leave = (event: FocusEvent) => {
      if (viewport.contains(event.relatedTarget as Node | null)) return;
      focused = false;
      wake();
    };

    viewport.addEventListener('wheel', wheel, { passive: false });
    viewport.addEventListener('keydown', key);
    viewport.addEventListener('pointerdown', down);
    viewport.addEventListener('pointermove', move);
    viewport.addEventListener('mouseenter', over);
    viewport.addEventListener('mouseleave', out);
    viewport.addEventListener('focusin', enter);
    viewport.addEventListener('focusout', leave);
    still.addEventListener('change', wake);
    addEventListener('easi-motion', wake);

    return () => {
      viewport.style.overflow = '';
      viewport.style.touchAction = '';
      cancelAnimationFrame(frame);
      sizes.disconnect();
      seen.disconnect();
      removeEventListener('pointerup', end);
      removeEventListener('pointercancel', end);
      viewport.removeEventListener('wheel', wheel);
      viewport.removeEventListener('keydown', key);
      viewport.removeEventListener('pointerdown', down);
      viewport.removeEventListener('pointermove', move);
      viewport.removeEventListener('mouseenter', over);
      viewport.removeEventListener('mouseleave', out);
      viewport.removeEventListener('focusin', enter);
      viewport.removeEventListener('focusout', leave);
      still.removeEventListener('change', wake);
      removeEventListener('easi-motion', wake);
    };
  };
}
