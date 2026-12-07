// The logged-in admin's shapes, beside the landing's building blocks (ui.ts): its pages' icons, headings and rows.

import { ICONS } from './icons.ts';
import type { Page } from './route.ts';

/** Each page's icon in the sidebar. */
export const PAGE_ICONS: Record<Page, string> = { replays: ICONS.replay, agents: ICONS.agents, settings: ICONS.settings, proxies: ICONS.proxies, security: ICONS.security };
/** A page's list: each row a card of its own on the page's surface, set apart by space, never a rule or a border. */
export const rows = 'grid gap-2';
export const row = 'rounded-2xl bg-card px-4';
/** A small label beside a row's name or in its meta line, in small capitals as the new design's meta lines; its tone
 * (its colour alone) says what kind. */
export const chip = 'inline-flex items-center gap-1.5 font-mono text-[10.5px] font-semibold uppercase tracking-[0.1em]';
export const CHIP_TONES = {
  neutral: 'text-muted',
  accent: 'text-[light-dark(var(--color-accent),#7a9dff)]',
  good: 'text-good',
  bad: 'text-bad',
};
/** A row's leading icon, in its tile: quiet, on the card it sits in. */
export const rowBadge = 'relative grid size-9 shrink-0 place-items-center rounded-lg bg-paper text-muted';
