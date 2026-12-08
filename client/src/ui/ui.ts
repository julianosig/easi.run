// The landing's building blocks, as Tailwind classes, so every view uses the same few shapes.

import { Codec } from '../protocol.ts';

export const focusRing = 'focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-accent';
/** The pill buttons of the new design: one shape, `pillQuiet` for a way round, `pillBlue`, a sober blue, for the thing
 * to do. Their sides' padding is the caller's (an icon after the words takes less on that side). */
export const pill = `group inline-flex items-center gap-2 rounded-full py-2.5 text-sm font-semibold transition disabled:cursor-default disabled:opacity-50 ${focusRing}`;
export const pillQuiet = 'bg-wash text-muted ring-1 ring-line hover:text-ink';
export const pillBlue = 'bg-[#1e40af] text-white hover:bg-[#2449c2]';
/** A button that reads as a link: a small action beside text. */
export const textLink = `text-sm font-semibold text-accent hover:underline rounded ${focusRing}`;

/** What a button is for: the one main action of its view (primary), any other (secondary), one that removes or ends
 * something (danger), or a quiet one beside content (ghost; alone as an icon, tinted by its tone). */
export type ButtonVariant = 'primary' | 'secondary' | 'danger' | 'ghost' | 'you';
/** A ghost button's colour: what its icon means at a glance (edit is the accent, delete and close the danger). */
export type ButtonTone = 'neutral' | 'accent' | 'danger';
/** sm in rows and bars, md in forms and dialogs, lg the full-width action of a screen before a login, xl a page's add
 * (an icon alone, round; see PageHeader). */
export type ButtonSize = 'sm' | 'md' | 'lg' | 'xl';

const BUTTON = `inline-flex shrink-0 items-center justify-center gap-2 font-semibold transition disabled:cursor-default disabled:opacity-50 ${focusRing}`;
const VARIANTS: Record<ButtonVariant, string> = {
  primary: 'bg-[#1e40af] text-white hover:bg-[#2449c2]',
  /** The person's coral, for what stands beside the brand's blue. */
  you: 'bg-you text-white hover:brightness-95',
  secondary: 'bg-wash text-ink ring-1 ring-line hover:ring-ink/25',
  danger: 'bg-wash text-bad ring-1 ring-bad/30 hover:bg-bad/10',
  ghost: '',
};
const TONES: Record<ButtonTone, string> = {
  neutral: 'text-muted hover:bg-wash hover:text-ink',
  accent: 'text-accent hover:bg-accent-soft',
  danger: 'text-bad hover:bg-bad/10',
};
const SIZES: Record<ButtonSize, string> = { sm: 'px-3.5 py-2 text-sm', md: 'px-4 py-2.5 text-[15px]', lg: 'w-full px-5 py-3.5 text-base', xl: 'w-full px-5 py-3.5 text-base' };
/** An icon alone: a square, as tall as a button of its size with words. */
const SQUARES: Record<ButtonSize, string> = { sm: 'size-9', md: 'size-10', lg: 'size-12', xl: 'size-14' };

/** A button's classes: the one place every button's look is set (Button.svelte; an anchor that acts as one). */
export const buttonClass = (variant: ButtonVariant = 'secondary', size: ButtonSize = 'md', iconOnly = false, tone: ButtonTone = 'neutral') =>
  `${BUTTON} ${variant === 'ghost' ? TONES[tone] : VARIANTS[variant]} ${iconOnly ? SQUARES[size] : SIZES[size]} ${iconOnly && size !== 'xl' ? 'rounded-lg' : 'rounded-full'}`;
/** A one-line field, the new design's pill (see PillField): lit in the sober blue as it is typed in. */
export const field =
  'w-full rounded-full bg-field px-5 pb-3.5 pt-4.5 text-[15px] text-ink outline-none ring-1 ring-line transition placeholder:text-muted/60 hover:ring-ink/25 focus:ring-2 focus:ring-[#1e40af]';
/** A field's name floating on its top edge, on a ground of its own: lit in the sober blue while the field has the focus
 * (its parent is a `group`). */
export const floatLabel =
  'pointer-events-none absolute -top-2.5 left-4 z-10 rounded-full bg-[light-dark(#e8eeff,#151d36)] px-2.5 py-0.5 text-[11px] font-semibold leading-4 text-[light-dark(#1e40af,#9db4ff)] ring-1 ring-[light-dark(#c9d6fb,#22305a)] transition-colors group-focus-within:text-[light-dark(#1e40af,#7c9cff)] group-focus-within:ring-[#1e40af]';
/** A field for a 6-digit code: its digits large, spaced and centred. */
export const codeField = field.replace('text-[15px]', 'text-center font-mono text-xl tracking-[0.35em]');
export const label = 'mb-1.5 mt-4 block text-sm font-semibold';
/** The headline of a screen before a login (see `Gate`), at the landing's scale, its lead and its main button. */
export const gateTitle = 'text-[clamp(2.25rem,3.1vw,3rem)] font-semibold leading-[1.04] tracking-[-0.035em] text-balance';
/** The headline of a step inside one of those screens (adding the app, saving the recovery codes). */
export const gateStepTitle = 'text-[clamp(1.875rem,2.4vw,2.25rem)] font-semibold leading-[1.08] tracking-[-0.03em] text-balance';
/** A step's headline where it sits in a page after a login. */
export const stepTitle = 'text-xl font-semibold tracking-[-0.02em]';
export const gateLead = 'mt-3 text-[17px] leading-relaxed text-pretty text-muted';
/** What each video codec is called on screen (no codec, lossless tiles only, is a message of the session's). */
export const CODEC_NAMES: Partial<Record<Codec, string>> = { [Codec.Av1]: 'AV1', [Codec.H264]: 'H.264' };

/** A traffic rate in kilobits a second as it is written: whole kbit under 1000 once rounded, else Mbit to one decimal
 * (999.6 kbit is "1.0 Mbit", never "1000 kbit"). */
export function trafficRate(kbit: number): { mega: boolean; rate: string } {
  return Math.round(kbit) >= 1000 ? { mega: true, rate: (kbit / 1000).toFixed(1) } : { mega: false, rate: kbit.toFixed(0) };
}

/** Closes the dialogs open in the screen's place (Dialog.svelte, the chat's picker, the replay player): something in the
 * sidebar beside them was chosen. False when one stays open, busy with what it sends (a start, a save), which nothing
 * else is then to open over. */
export function closeDialogs(): boolean {
  const asked = new CustomEvent<{ refused: boolean }>('easi-close-dialogs', { detail: { refused: false } });
  dispatchEvent(asked);
  return !asked.detail.refused;
}
