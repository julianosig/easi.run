// The day a replay is of, as the player's calendar marks it (RunCalendar).

/** The day `ms` is of where the page is read, as a date field writes one: `2026-11-18`. */
export function dayOf(ms: number): string {
  const at = new Date(ms);
  const two = (n: number) => String(n).padStart(2, '0');
  return `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}`;
}
