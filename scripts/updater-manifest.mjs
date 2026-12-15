// The updater manifest (latest.json) for a release: version, notes, date and the signed
// Windows installer. Usage: node updater-manifest.mjs <version> <tag> <owner/repo> <sig file> [notes file]
import { existsSync, readFileSync } from "node:fs";

const [version, tag, repo, sigFile, notesFile] = process.argv.slice(2);
if (!version || !tag || !repo || !sigFile) {
  console.error("Usage: node updater-manifest.mjs <version> <tag> <owner/repo> <sig file> [notes file]");
  process.exit(2);
}
const signature = readFileSync(sigFile, "utf8").trim();
if (!signature) {
  console.error(`${sigFile} is empty: the installer was not signed.`);
  process.exit(1);
}
const notes = notesFile && existsSync(notesFile) ? readFileSync(notesFile, "utf8").trim() : `SnLauncher ${version}`;
const manifest = {
  version,
  notes,
  pub_date: new Date().toISOString(),
  platforms: {
    "windows-x86_64": {
      signature,
      url: `https://github.com/${repo}/releases/download/${tag}/SnLauncher_${version}_x64-setup.exe`,
    },
  },
};
console.log(JSON.stringify(manifest, null, 2));
