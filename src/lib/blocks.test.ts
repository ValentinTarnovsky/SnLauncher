import { describe, expect, it } from "vitest";
import { blockFor, presetBlock } from "./blocks";

describe("blockFor", () => {
  it("gives each kind of version its own block", () => {
    const fabric = blockFor("1.21.11", "fabric");
    const optifine = blockFor("1.8.9", "optifine");
    const drop = blockFor("26.3", "fabric");
    expect(new Set([fabric, optifine, drop, presetBlock]).size).toBe(4);
    // Without a loader (clients the official launcher opened) the version decides.
    expect(blockFor("1.8.9")).toBe(optifine);
    expect(blockFor("1.20.4")).toBe(fabric);
    expect(blockFor("26.1.2")).toBe(drop);
  });
});
