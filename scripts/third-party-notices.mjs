// Third-party notices for what a build ships: the fonts (THIRD-PARTY-NOTICES.md, by hand), the
// JavaScript libraries inside the interface and the Rust crates inside the two programs.
// Usage: node third-party-notices.mjs <output file>
// Fails when a library comes without its license text and scripts/licenses has none for it.
import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const out = process.argv[2];
if (!out) {
  console.error("Usage: node third-party-notices.mjs <output file>");
  process.exit(2);
}
const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const TARGET = "x86_64-pc-windows-msvc";
const LICENSE_FILE = /^(licen[cs]e|copying|notice|unlicense|copyright)/i;

/** The text of every license file in `dir`. */
function licenseTexts(dir) {
  return readdirSync(dir, { withFileTypes: true })
    .filter((f) => f.isFile() && LICENSE_FILE.test(f.name) && !f.name.endsWith(".spdx"))
    .map((f) => readFileSync(join(dir, f.name), "utf8").replace(/\r\n/g, "\n").trim())
    .filter(Boolean);
}

/** The license texts `name` ships, or the ones scripts/licenses keeps for it: some libraries
 * publish packages without the license their repository has. `/` in a name is `+` there. */
function textsOf(name, dir) {
  const own = licenseTexts(dir);
  if (own.length) return own;
  const kept = join(root, "scripts", "licenses", `${name.replaceAll("/", "+")}.txt`);
  return existsSync(kept) ? [readFileSync(kept, "utf8").replace(/\r\n/g, "\n").trim()] : [];
}

/** npm packages installed for production: the ones Vite can put in the bundle. */
function npmPackages() {
  const lock = JSON.parse(readFileSync(join(root, "package-lock.json"), "utf8"));
  return Object.entries(lock.packages)
    .filter(([path, p]) => path && !p.dev && !p.optional)
    .map(([path, p]) => {
      const name = path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length);
      return { name, version: p.version, license: p.license, texts: textsOf(name, join(root, path)) };
    })
    // Their license is in THIRD-PARTY-NOTICES.md already.
    .filter((p) => !p.name.startsWith("@fontsource/"));
}

/** Crates linked into snlauncher.exe or snl.exe (no build or test dependencies). */
function crates() {
  const args = ["metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET];
  const meta = JSON.parse(execFileSync("cargo", args, { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 }));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const seen = new Set(meta.workspace_members);
  const queue = [...seen];
  while (queue.length) {
    for (const d of nodes.get(queue.pop()).deps) {
      if (seen.has(d.pkg) || !d.dep_kinds.some((k) => k.kind === null)) continue;
      seen.add(d.pkg);
      queue.push(d.pkg);
    }
  }
  const own = new Set(meta.workspace_members);
  // A procedural macro runs in the compiler: nothing of it is in the programs.
  const macro = (p) => p.targets.some((t) => t.kind.includes("proc-macro"));
  return meta.packages
    .filter((p) => seen.has(p.id) && !own.has(p.id) && !macro(p))
    .map((p) => ({
      name: p.name,
      version: p.version,
      license: p.license,
      texts: textsOf(p.name, dirname(p.manifest_path)),
    }));
}

/** Every distinct license text once, numbered in the order the libraries need them. */
const licenses = new Map();
function numberOf(text) {
  // The same license wrapped or indented another way is the same license.
  const key = text.replace(/\s+/g, " ");
  if (!licenses.has(key)) licenses.set(key, { n: licenses.size + 1, text });
  return licenses.get(key).n;
}

function section(title, intro, list) {
  const bad = list.filter((p) => p.texts.length === 0);
  if (bad.length) {
    const names = bad.map((p) => `${p.name} ${p.version} (${p.license ?? "none declared"})`).join(", ");
    console.error(`No license text for: ${names}. Add the one from its repository to scripts/licenses.`);
    process.exit(1);
  }
  const rows = [...list]
    .sort((a, b) => (a.name < b.name ? -1 : a.name > b.name ? 1 : 0))
    .map((p) => {
      const texts = p.texts.map((x) => `[${numberOf(x)}]`).join(" ");
      return `- ${p.name} ${p.version} (${p.license ?? "see its text"}): ${texts}`;
    });
  return `# ${title}\n\n${intro}\n\n${rows.join("\n")}\n`;
}

function licenseSection() {
  const parts = [...licenses.values()].map(({ n, text }) => {
    // A fence longer than any in the text, so no license can end it.
    const fence = "`".repeat(Math.max(3, ...(text.match(/`+/g) ?? []).map((f) => f.length + 1)));
    return `## [${n}]\n\n${fence}\n${text}\n${fence}`;
  });
  return `# License texts\n\n${parts.join("\n\n")}\n`;
}

const js = npmPackages();
const rust = crates();
if (js.length === 0 || rust.length === 0) {
  console.error("Found no libraries: is `npm ci` done?");
  process.exit(1);
}
const file = [
  readFileSync(join(root, "THIRD-PARTY-NOTICES.md"), "utf8").replace(/\r\n/g, "\n").trimEnd() + "\n",
  section("JavaScript libraries", "In SnLauncher's interface. The numbers point to the license texts below.", js),
  section(
    "Rust crates",
    "In SnLauncher and the snl command, unmodified. The numbers point to the license texts below; the source of each one is at https://crates.io/crates/<name>/<version>.",
    rust,
  ),
  licenseSection(),
].join("\n");
mkdirSync(dirname(resolve(out)), { recursive: true });
writeFileSync(out, file);
console.log(`${out}: ${js.length} JavaScript libraries, ${rust.length} crates, ${Math.round(file.length / 1024)} KB.`);
