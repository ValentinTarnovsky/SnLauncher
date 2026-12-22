import { describe, expect, it } from "vitest";
import type { GuardSettings } from "./api";
import { guardForm, readGuard } from "./guard";

const saved: GuardSettings = {
  enabled: true,
  warn_over_mb: 1234,
  critical_over_mb: 6144,
  cap_enabled: true,
  cap_over_mb: 8191,
  system_warn_pct: 75,
  system_critical_pct: 88,
  reminder_hours: 48,
};
const form = guardForm(saved);
const message = (f: () => unknown) => {
  try {
    f();
  } catch (e) {
    return (e as { message: string }).message;
  }
  return null;
};

describe("readGuard", () => {
  it("keeps the exact value of what nobody touched", () => {
    expect(form.warn).toBe("1,21");
    expect(readGuard(saved, saved, form)).toEqual(saved);
    expect(readGuard(saved, saved, { ...form, critical: "4,5" })).toEqual({ ...saved, critical_over_mb: 4608 });
  });

  it("says which field is not a number", () => {
    for (const text of ["", "abc", "3 GB", "-1", "1e3"]) {
      expect(message(() => readGuard(saved, saved, { ...form, cap: text }))).toMatch(/^Tope: /);
    }
    expect(message(() => readGuard(saved, saved, { ...form, reminder: "1.5" }))).toMatch(/^Recordar tras: /);
    expect(message(() => readGuard(saved, saved, { ...form, systemWarn: "" }))).toMatch(/^PC: aviso: /);
  });

  it("ignores the fields that are switched off", () => {
    const junk = { ...form, cap: "x" };
    expect(readGuard(saved, { ...saved, cap_enabled: false }, junk)).toEqual({ ...saved, cap_enabled: false });
    const off = { ...saved, enabled: false };
    expect(readGuard(saved, off, { ...junk, warn: "", reminder: "?" })).toEqual(off);
  });
});
