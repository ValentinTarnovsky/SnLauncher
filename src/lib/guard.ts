// The guardian's numbers as Ajustes shows and reads them.
import type { GuardSettings, UiError } from "./api";

export interface GuardForm {
  warn: string;
  critical: string;
  cap: string;
  systemWarn: string;
  systemCritical: string;
  reminder: string;
}

/** GB with up to two decimals, as typed in the fields. */
const toGb = (mb: number) => String(Math.round((mb / 1024) * 100) / 100).replace(".", ",");

export function guardForm(g: GuardSettings): GuardForm {
  return {
    warn: toGb(g.warn_over_mb),
    critical: toGb(g.critical_over_mb),
    cap: toGb(g.cap_over_mb),
    systemWarn: String(g.system_warn_pct),
    systemCritical: String(g.system_critical_pct),
    reminder: String(g.reminder_hours),
  };
}

const bad = (message: string): UiError => ({ code: "error", message });

function gb(text: string, field: string): number {
  if (!/^\d+([.,]\d+)?$/.test(text.trim())) throw bad(`${field}: escribí los GB con números, por ejemplo 3 o 4,5.`);
  return Math.round(Number(text.trim().replace(",", ".")) * 1024);
}

function whole(text: string, field: string): number {
  if (!/^\d{1,4}$/.test(text.trim())) throw bad(`${field}: escribí un número entero.`);
  return Number(text.trim());
}

/**
 * `now` (the switches as they are) with the numbers of `form`. A field nobody touched keeps the
 * exact value of `saved`, which the form shows rounded, and so does one that is switched off.
 * Throws the UiError to show.
 */
export function readGuard(saved: GuardSettings, now: GuardSettings, form: GuardForm): GuardSettings {
  const shown = guardForm(saved);
  const read = (key: keyof GuardForm, old: number, on: boolean, parse: (t: string, f: string) => number, name: string) =>
    !on || form[key] === shown[key] ? old : parse(form[key], name);
  const on = now.enabled;
  return {
    ...now,
    warn_over_mb: read("warn", saved.warn_over_mb, on, gb, "Aviso"),
    critical_over_mb: read("critical", saved.critical_over_mb, on, gb, "Crítico"),
    cap_over_mb: read("cap", saved.cap_over_mb, on && now.cap_enabled, gb, "Tope"),
    system_warn_pct: read("systemWarn", saved.system_warn_pct, on, whole, "PC: aviso"),
    system_critical_pct: read("systemCritical", saved.system_critical_pct, on, whole, "PC: crítico"),
    reminder_hours: read("reminder", saved.reminder_hours, on, whole, "Recordar tras"),
  };
}
