/**
 * An open editor whose instance changed somewhere else: every field still as it was read takes
 * its new value, and what the user typed stays.
 */
export function rebase<T extends object>(draft: T, read: T, now: T): T {
  const out = { ...draft };
  for (const key of Object.keys(now) as (keyof T)[]) {
    if (draft[key] === read[key]) out[key] = now[key];
  }
  return out;
}
