import { describe, expect, it } from "vitest";
import type { ClientView } from "./api";
import { clientState, isClient, pendingChanges, refOf } from "./client";

const START = 1_800_000_000;
const client = (p: Partial<ClientView> = {}): ClientView => ({
  pid: 10,
  instance_id: "a",
  instance_name: "A",
  version: "1.21.11",
  started_at: START,
  private_bytes: 1,
  window: true,
  level: "ok",
  xmx_mb: 4096,
  loader: null,
  account: "Alpha_1",
  isolated: true,
  ram_history: [],
  ...p,
});
const at = (s: number) => (START + s) * 1000;

describe("clientState", () => {
  it("names what is seen, apart from offering a forced close", () => {
    const idle = { phase: "idle" };
    expect(clientState(client(), idle, at(10))).toMatchObject({ label: "Abierto", force: false, tone: "running" });
    expect(clientState(client({ window: false }), idle, at(10))).toMatchObject({ label: "Arrancando", force: false });
    expect(clientState(client({ window: false }), idle, at(100))).toMatchObject({ label: "Sin ventana", force: true });
    // Windows refused the close: it has a window all the same.
    expect(clientState(client(), { phase: "idle", noWindow: true }, at(10))).toMatchObject({ label: "Abierto", force: true });
  });

  it("gives a close its time before calling the client stuck", () => {
    const closing = { phase: "stopping", stopAt: at(500) };
    expect(clientState(client(), closing, at(505))).toMatchObject({ label: "Cerrando", force: false });
    expect(clientState(client(), closing, at(530))).toMatchObject({ label: "No responde", force: true, tone: "warn" });
    expect(clientState(client({ window: false }), closing, at(530)).label).toBe("Sin ventana");
  });

  it("keeps the memory level first", () => {
    expect(clientState(client({ level: "critical", window: false }), { phase: "idle" }, at(100)).tone).toBe("critical");
  });
});

describe("isClient", () => {
  it("needs the start time too: a process id comes back", () => {
    expect(isClient(refOf(client()), client())).toBe(true);
    expect(isClient(refOf(client()), client({ started_at: START + 1 }))).toBe(false);
    expect(isClient(undefined, client())).toBe(false);
    expect(isClient(refOf(client()), undefined)).toBe(false);
  });
});

describe("pendingChanges", () => {
  const saved = { version: "1.21.11", ram_mb: 4096, isolated: true, account: "alpha_1" };
  it("lists only what the next start changes", () => {
    expect(pendingChanges(saved, client())).toEqual([]);
    expect(pendingChanges({ ...saved, account: null }, client())).toEqual([]);
    expect(pendingChanges({ version: "1.8.9", ram_mb: 6144, isolated: false, account: null }, client())).toEqual([
      "1.8.9",
      "6 GB",
      "carpetas de Lunar",
    ]);
    expect(pendingChanges({ ...saved, account: "Beta_2" }, client())).toEqual(["cuenta Beta_2"]);
  });
  it("says nothing about what is not known", () => {
    const blind = client({ version: "", xmx_mb: null, account: null, isolated: null });
    expect(pendingChanges({ version: "1.8.9", ram_mb: 1, isolated: false, account: "B" }, blind)).toEqual([]);
  });
});
