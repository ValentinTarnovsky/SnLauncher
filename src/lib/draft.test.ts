import { expect, it } from "vitest";
import { rebase } from "./draft";

it("takes the changes made meanwhile and keeps what was typed", () => {
  const read = { name: "A", ram_mb: 4096, server: null as string | null };
  const typed = { ...read, name: "B" };
  expect(rebase(typed, read, { ...read, ram_mb: 2048 })).toEqual({ name: "B", ram_mb: 2048, server: null });
  // Both changed the same field: the one being typed wins.
  expect(rebase(typed, read, { ...read, name: "C", server: "x" })).toEqual({ name: "B", ram_mb: 4096, server: "x" });
});
