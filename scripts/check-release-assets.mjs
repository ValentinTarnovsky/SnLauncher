// Release health gate: the release must be a draft of the tag that holds exactly the expected
// assets for its version (each distributable with its .sha256).
// Usage: node check-release-assets.mjs <release.json from GitHub's API> <tag> <version>
import { readFileSync } from "node:fs";

const [file, tag, version] = process.argv.slice(2);
const release = JSON.parse(readFileSync(file, "utf8"));
const names = release.assets.map((a) => a.name).sort();
const dist = [`SnLauncher_${version}_x64-setup.exe`, `SnLauncher-${version}-portable.zip`];
// Plus the updater's signature and manifest.
const expected = [
  ...dist.flatMap((d) => [d, `${d}.sha256`]),
  `SnLauncher_${version}_x64-setup.exe.sig`,
  "latest.json",
].sort();
const missing = expected.filter((n) => !names.includes(n));
const extra = names.filter((n) => !expected.includes(n));
if (tag !== `v${version}`) {
  console.error(`Tag ${tag} does not match package.json version ${version}.`);
  process.exit(1);
}
if (release.draft !== true || release.tag_name !== tag) {
  console.error(`Release ${release.id} is not the draft of ${tag} (tag ${release.tag_name}, draft ${release.draft}).`);
  process.exit(1);
}
const partial = release.assets.filter((a) => a.state !== "uploaded").map((a) => a.name);
if (partial.length) {
  console.error(`Release ${tag}: still uploading [${partial.join(", ")}].`);
  process.exit(1);
}
if (missing.length || extra.length) {
  console.error(`Release ${tag}: missing [${missing.join(", ")}], unexpected [${extra.join(", ")}].`);
  process.exit(1);
}
console.log(`Release ${tag}: all ${expected.length} assets present.`);
