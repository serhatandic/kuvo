// Write the signed pack's inputs from native box resources and a built program.
// COMPAT(2027-03-11): the historical bridge validates engine, engines and the keeper's V=
// line even for a Rust pack, and can download that engine before switching.
// These are old-reader metadata only, never the native agent's version or
// installation source. Remove them when direct updates from that bridge retire.
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const [root, version, given, kind, executable] = process.argv.slice(2);
if (!root || !/^\d+\.\d+\.\d+(-beta\.\d+)?$/.test(version) ||
    !given || !["unix", "windows"].includes(kind) || !executable) {
  throw new Error("Usage: rust-box-files.mjs <root> <version> <folder> <unix|windows> <executable>");
}
const folder = path.resolve(given);
const resources = path.join(root, "box/resources");
const sha = data => createHash("sha256").update(data).digest("hex");
const read = name => fs.readFileSync(path.join(resources, name));
const pin = JSON.parse(read("shared/engine-pin.json"));
if (!/^\d+\.\d+\.\d+$/.test(pin.version)) throw new Error("Invalid compatibility engine version");
for (const system of ["darwin", "linux", "windows"]) {
  for (const arch of system === "windows" ? ["x86_64"] : ["aarch64", "x86_64"]) {
    const build = pin[system]?.[arch];
    if (!build?.url.endsWith(`-${pin.version}.tgz`) || !/^sha512-[A-Za-z0-9+/]{86}==$/.test(build.integrity))
      throw new Error(`Missing engine build for ${system} ${arch}`);
  }
}
const files = new Map();
const add = (name, mode, data) => {
  if (files.has(name)) throw new Error(`Duplicate pack entry: ${name}`);
  files.set(name, { mode, data: Buffer.from(data) });
};
const boot = ["kuvo-launch", "kuvo-start", "kuvo-setsid", "kuvo-switch-from-beta"];
const namesEngine = new Set(["kuvo-launch", "kuvo-start", "kuvo-npx", "runtime/node"]);
function keeper(name) {
  const text = read(`keeper/${name}`).toString("utf8");
  const parts = text.split("@ENGINE@");
  if (parts.length !== (namesEngine.has(name) ? 2 : 1)) throw new Error(`Wrong engine marker in ${name}`);
  return parts.join(pin.version);
}
for (const name of boot) add(`bin/${name}`, 0o700, keeper(name));
add("bin/.kuvo-boot", 0o644, sha(boot.map(name => `${name}\n${keeper(name)}`).join("\n")));
add("bin/.kuvo-start-keeper", 0o700, keeper("kuvo-start"));
for (const name of ["kuvo-wake", "kuvo-npx", "runtime/node"]) {
  const text = keeper(name).replace(
    `BUN_BE_BUN=1 exec "$HOME/.kuvo-code/engine/${pin.version}/opencode"`,
    'KUVO_HOME="${KUVO_HOME:-$HOME/.kuvo-code}" exec "${KUVO_HOME:-$HOME/.kuvo-code}/bin/kuvo-box" bun'
  );
  add(`bin/${name}`, 0o755, text);
}
add("bin/kuvo-link.js", 0o600, read("keeper/legacy-link.js"));
add("config/opencode/plugins/kuvo-code.js", 0o644, read("plugins/kuvo-code.js"));
add(kind === "windows" ? "bin/kuvo-box.exe" : "bin/kuvo-box", 0o700, fs.readFileSync(executable));
// Old stored programs remain usable in migration fixtures. Newly staged
// releases also carry the independent keeper in the signed file list.
const independent = kind === "windows" ? "kuvo-keeper.exe" : "kuvo-keeper";
const keeperExecutable = path.join(path.dirname(executable), independent);
if (fs.existsSync(keeperExecutable)) add(`bin/${independent}`, 0o700, fs.readFileSync(keeperExecutable));
if (kind === "windows") {
  for (const [name, mode] of [["libunwind.dll", 0o644], ["kuvo-starter.exe", 0o700]])
    add(`bin/${name}`, mode, fs.readFileSync(path.join(path.dirname(executable), name)));
}
// Older native readers still expect the browser keeper in a release. Fill the
// retained script from the same configuration compiled into the Rust browser.
const browserSource = read("browser/frame-policy.js").toString() + "\n" + read("browser/kuvo-browser.js").toString();
function fill(source, marker, value) {
  const pieces = source.split(marker);
  if (pieces.length !== 2) throw new Error("Expected one browser source marker");
  return pieces.join(value);
}
const browser = "// Built from box/resources/browser by scripts/rust-box-files.mjs. Never edit the bundle.\n" +
  fill(fill(browserSource, 'const KEEPER = "0.0.0-keeper-from-its-sources";',
    `const KEEPER = "${sha(browserSource).slice(0,12)}";`),
    '/*KUVO_CONFIG*/ { scripts: {}, tools: [], instructions: "", vaultInstructions: "", searchEngines: [] }',
    JSON.stringify(JSON.parse(read("browser/config.json"))));
add("bin/kuvo-browser.js", 0o644, `// kuvo-browser ${sha(browser).slice(0,16)}\n${browser}`);
for (const name of ["integrations.json", "integrations-mac.json", "mcp-catalog.json"])
  add(`bin/${name}`, 0o644, read(`catalogs/${name}`));
add("bin/bot-words.json", 0o644, read("shared/bot-words.json"));
add("bin/box-version", 0o644, version);
const entries = [...files].sort(([a], [b]) => a < b ? -1 : a > b ? 1 : 0);
const builds = system => Object.fromEntries(["aarch64","x86_64"].map(arch =>
    [arch, { integrity: pin[system][arch].integrity, url: pin[system][arch].url }]));
const manifest = {
  formatVersion: 1, kuvo: "box/1", launch: "rust", windows: pin.windows,
  darwin: builds("darwin"), engine: pin.version, engines: [pin.version],
  files: Object.fromEntries(entries.map(([name,{data}]) => [name, sha(data)])),
  linux: builds("linux"), version,
};
fs.mkdirSync(folder, { recursive: true });
if (fs.readdirSync(folder).length) throw new Error(`${folder} isn't empty`);
fs.chmodSync(folder, 0o755);
for (const [name, { mode, data }] of [...entries, ["box.json", { mode: 0o644, data: JSON.stringify(manifest, null, 2) + "\n" }]]) {
  const dest = path.join(folder, name);
  const parent = path.dirname(dest);
  fs.mkdirSync(parent, { recursive: true, mode: 0o755 });
  for (let dir = parent; dir !== path.resolve(folder); dir = path.dirname(dir)) fs.chmodSync(dir, 0o755);
  fs.writeFileSync(dest, data, { mode });
  fs.chmodSync(dest, mode);
}
