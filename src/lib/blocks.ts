// The block each card shows: one look per kind of version, for a Minecraft feel at a glance.
import amethyst from "../assets/mc/block-amethyst.webp";
import cobble from "../assets/mc/block-cobble.webp";
import grass from "../assets/mc/block-grass.webp";
import sn from "../assets/mc/block-sn.webp";

/** Amethyst for the 26.x drops, cobblestone for the old OptiFine versions, grass for Fabric. */
export function blockFor(version: string, loader?: string): string {
  if (/^2\d\./.test(version)) return amethyst;
  if (loader !== undefined) return loader === "fabric" ? grass : cobble;
  const minor = /^1\.(\d+)/.exec(version);
  return minor && Number(minor[1]) < 14 ? cobble : grass;
}

/** Presets (several clients at once) show the SN block. */
export const presetBlock = sn;
