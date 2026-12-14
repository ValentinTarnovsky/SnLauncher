// The project never uses the em dash or the en dash (U+2014, U+2013): a plain "-" instead.
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";

const ROOT = process.cwd();
const SKIP = new Set(["node_modules", "target", "dist", "gen", ".git", "icons"]);
// Built from char codes so this file does not contain the characters it looks for.
const DASHES = new RegExp(`[${String.fromCharCode(0x2013, 0x2014)}]`);
const TEXT = /\.(rs|ts|tsx|css|html|json|md|toml|yml|yaml|mjs|cjs)$/;

function files(dir: string): string[] {
  return readdirSync(dir).flatMap((name: string) => {
    if (SKIP.has(name) || name === "package-lock.json") return [];
    const p = join(dir, name);
    if (statSync(p).isDirectory()) return files(p);
    return TEXT.test(name) ? [p] : [];
  });
}

describe("brand", () => {
  it("has no em dash or en dash in any text file", () => {
    const bad = files(ROOT).filter((f) => DASHES.test(readFileSync(f, "utf8")));
    expect(bad.map((f) => relative(ROOT, f))).toEqual([]);
  });
});
