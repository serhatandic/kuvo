import { cpSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { isolatedEnv, readJSON, scratch, typescriptRuntime } from "../adapter.mjs";
import { saveAppSnapshot } from "./app-snapshot.mjs";
import { runSync, save, tags, withTag } from "./tagged.mjs";

const worker = fileURLToPath(new URL("./generate-tag.mjs", import.meta.url));
const captured = fileURLToPath(new URL("./fixtures/golden-home.tar.gz", import.meta.url));
const capturedRoot = "/tmp/kc-ppVRln";
const appWorld = fileURLToPath(new URL("./app-world.ts", import.meta.url));

export async function generateRelease(tag, destination, { app = process.platform === "darwin" } = {}) {
  mkdirSync(destination, { mode: 0o700 });
  await withTag(tag, world => {
    runSync(process.execPath, ["--disable-warning=MODULE_TYPELESS_PACKAGE_JSON", worker, tag, world.commit, world.script, destination],
      isolatedEnv(world.root), world.root);
    if (!app) return;
    const env = { ...isolatedEnv(world.root), BUN_BE_BUN: "1" };
    const mac = JSON.parse(runSync(typescriptRuntime(), ["--no-env-file", appWorld, destination], env, world.root));
    const vectors = path.join(destination, "vectors.json");
    const { setup } = readJSON(vectors);
    saveAppSnapshot(world, tag, JSON.parse(setup.output), JSON.parse(setup.input), path.join(mac.S, "phone-link.json"), vectors);
    const appLink = path.join(mac.S, "box", "bin", "kuvo-link.js");
    mkdirSync(path.dirname(appLink), { recursive: true });
    cpSync(world.script, appLink);
    save(path.join(destination, "app-world.json"), mac);
  });
}

export function generateCurrent(destination) {
  // The fixed capture was written by the original beta storage writers. Make
  // a fresh copy for each scenario; only relocate readable paths, not binary
  // databases or signatures. The Rust oracle checks the original bytes.
  mkdirSync(destination, { recursive: true, mode: 0o700 });
  const env = isolatedEnv(destination);
  runSync("tar", ["-xzf", captured, "-C", destination], env, destination);
  const home = path.join(destination, "machine");
  const directory = path.join(destination, "project");
  const relocate = folder => {
    for (const entry of readdirSync(folder, { withFileTypes: true })) {
      const file = path.join(folder, entry.name);
      if (entry.isDirectory()) relocate(file);
      else if (entry.isFile()) {
        const bytes = readFileSync(file);
        if (bytes.includes(0)) continue;
        const before = bytes.toString("utf8");
        if (!before.includes(capturedRoot)) continue;
        writeFileSync(file, before.replaceAll("/private" + capturedRoot, destination).replaceAll(capturedRoot, destination));
      }
    }
  };
  relocate(destination);
  return { home, directory, env: { ...env, KUVO_HOME: home } };
}

// Each invocation creates a new cache entry. It never writes over an existing fixture.
// `--releases` makes only the tagged releases (what the Rust Mac move scenarios start from).
if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const args = process.argv.slice(2);
  const releasesOnly = args.includes("--releases");
  const folder = args.find(arg => arg !== "--releases");
  const cache = folder ? mkdtempSync(path.join(path.resolve(folder), "kuvo-golden-")) : scratch();
  for (const tag of tags) await generateRelease(tag, path.join(cache, tag));
  if (!releasesOnly) {
    generateCurrent(path.join(cache, "current"));
  }
  console.log(cache);
}
